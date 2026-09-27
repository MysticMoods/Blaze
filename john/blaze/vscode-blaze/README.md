# Blaze for VS Code

Syntax highlighting, snippets, and the Blaze language server:

- **Diagnostics as you type**: syntax errors, invalid characters, undefined
  names (with "did you mean"), statements with no effect (`a == b` meant as
  `a = b`), and type warnings — the same checks `blaze run` makes before
  running.
- **The outline**: the Outline view, breadcrumbs, and Go to Symbol in Editor
  (`Ctrl+Shift+O`) list functions, classes with their methods and fields, and
  module-level variables.
- **Go to Definition** (`F12`, or Ctrl/Cmd+click) for parameters, locals,
  closures, loop variables, and the file's functions, classes, and variables —
  and through imports into other files: `module.name`, a name brought in by
  `from module import name`, and the module's own name.
- **Find All References** (`Shift+F12`) and **Rename Symbol** (`F2`) for the
  same, within the file — including uses inside f-string holes, and never a
  same-named variable of another function, an attribute, or a keyword
  argument. A rename that could change what the program means (to a name the
  file already uses, or a builtin, or of a name also passed by keyword) is
  refused with the reason.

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

## How it is built

| File | |
|---|---|
| `extension.js` | wiring to the editor — the one part only VS Code can run |
| `client.js` | a dependency-free LSP client: JSON-RPC over the server's stdin/stdout |
| `convert.js` | protocol values to VS Code types |
| `test/` | the client against the real `blaze lsp`, and the extension through a stand-in `vscode` module; `cargo test` runs both when Node is installed (`tests/vscode_client.rs`) |

The server itself is [`../lsp/server.bl`](../lsp/server.bl), written in Blaze
and compiled into the `blaze` binary as `blaze lsp`.
