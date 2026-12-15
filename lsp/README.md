# blaze-lsp

A [Language Server Protocol](https://microsoft.github.io/language-server-protocol/)
server for Blaze, written in Blaze.

```console
$ blaze lsp                    # the copy compiled into the binary
$ blaze run lsp/server.bl      # this source, while working on it
```

It speaks JSON-RPC on standard input and output and logs to standard error.

## What it does

- Keeps each open document's text (full sync).
- On open and on every change, publishes **diagnostics**: invalid input, syntax
  errors, undefined names (with "did you mean"), and type warnings — exactly
  what `blaze run` reports, because they come from the interpreter's own lexer,
  parser, and checker through the built-in `lang` module.
- Answers `textDocument/documentSymbol` with the file's outline: functions,
  classes with their methods and fields, and module-level variables.
- Answers `textDocument/definition`: where the name under the cursor is
  defined — a parameter, a local (including from inside a closure), a loop
  variable, a nested `def`, or a module-level function, class, or variable,
  following the language's scoping and `global` — and through imports into the
  module's file, found exactly as the interpreter finds it.
- Answers `textDocument/references`, `prepareRename`, and `rename`: every use
  of the same variable (by resolving each name to its definition, so another
  function's same-named local is left alone), inside f-string holes too. A
  rename that could change the program's meaning is refused with a reason.
- Answers `initialize`, `shutdown`, and `exit`; answers any other request with
  `MethodNotFound`; ignores unknown notifications; survives a message it cannot
  handle.

## Layout

| File | |
|---|---|
| `server.bl` | message framing, the request loop, documents, diagnostics, symbols, definitions |
| `GAPS.md` | every language gap found while building this, and its status |

`tests/lsp.rs` drives the server over real pipes — framing with multi-byte
text, diagnostic positions, recovery from bad messages, and exit codes.

## Next stages

1. Go-to-definition on attributes (`obj.method`), which needs types; then
   completion; references and rename across files.

The VS Code client is in [`../vscode-blaze/`](../vscode-blaze/README.md).
