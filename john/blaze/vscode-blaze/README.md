# Blaze for VS Code & Antigravity (`v1.4.0`)

Syntax highlighting, snippets, target-aware LSP diagnostics/completions, and integrated build/debug panels:

- **Status Bar Target Switcher**: Cycle between `VM`, `Native AOT`, `WASM32`, and `RP2040` and dynamically update diagnostics (`blaze/setTarget`) and target-specific completions without editing the file.
- **One-Click Editor Title Actions**:
  - **Run (`blaze run`)** in the integrated terminal.
  - **Dev (`blaze dev`)** live WASM32 + server rebuild.
  - **Flash Pico (`--target rp2040`)** builds `.uf2` and copies to `/media/$USER/RPI-RP2` (or `/run/media/$USER/RPI-RP2`, falling back to `picotool` if present).
- **Side-by-Side Codegen Inspector** (`Blaze: Inspect Generated Code`): Debounced split pane powered by built-in `blaze inspect` showing VM bytecode, transpiled C11/C23 (`raw_*` unboxed `# @strict` functions & ARC `blaze_release`/`blaze_tmp_drain`), WASM32 WAT disassembly, or RP2040 UF2 + ARMv6-M Thumb-1 disassembly.
- **Embedded Live Preview & Serial Monitor**: Preview `blaze dev` WASM apps or stream `/dev/ttyACM*` / `/dev/ttyUSB*` UART via `stty` and Node streams with zero native dependencies.

## Install

It is not on the Marketplace. It needs no `npm install`: it has no
dependencies beyond VS Code itself.

1. Put `blaze` on your `PATH` (the installer does this on Windows), or set
   **`blaze.path`** to the executable.
2. Copy or link this directory into your extensions folder, then reload VS Code:

   ```console
   # macOS / Linux
   ln -s "$PWD/vscode-blaze" ~/.vscode/extensions/blaze-lang
   ```

   ```powershell
   # Windows
   cmd /c mklink /J "%USERPROFILE%\.vscode\extensions\blaze-lang" "%CD%\vscode-blaze"
   ```

3. Open a `.bl` file. The server's log is in **Output → Blaze Language Server**.

## Settings

| Setting | Default | |
|---|---|---|
| `blaze.path` | `blaze` | The executable; the server is started as `<path> lsp` |
| `blaze.languageServer.enabled` | `true` | Turn the language server off, keeping highlighting and snippets |
| `blaze.defaultTarget` | `vm` | Default target (`vm`, `native`, `wasm32`, `rp2040`) |
| `blaze.dev.port` | `3000` | Port passed to `blaze dev --port` |
| `blaze.serial.port` | `/dev/ttyACM0` | Default UART device for Pico Serial Monitor |
| `blaze.serial.baudRate` | `115200` | Default baud rate for Pico Serial Monitor |

## How it is built

| File | |
|---|---|
| `extension.js` | editor wiring, status bar switcher, commands, LSP lifecycle |
| `targets.js` | target definitions, RP2040 UF2 BOOTSEL flashing, `blaze inspect` runner |
| `inspector.js` | side-by-side Codegen Inspector Webview |
| `panels.js` | Live Preview (`blaze dev`) and zero-dep `stty`/stream Serial Monitor |
| `client.js` | a dependency-free LSP client: JSON-RPC over the server's stdin/stdout |
| `convert.js` | protocol values to VS Code types |
| `test/` | Node tests against real `blaze lsp` and `blaze inspect` (`tests/vscode_client.rs`) |

The server itself is `lsp/server.bl`, written in Blaze and compiled into the
`blaze` binary as `blaze lsp`.
