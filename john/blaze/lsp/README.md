# blaze-lsp

A [Language Server Protocol](https://microsoft.github.io/language-server-protocol/)
server for Blaze, written in Blaze.

```console
$ cd john/blaze
$ blaze run lsp/server.bl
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
  defined in the same file — a parameter, a local (including from inside a
  closure), a loop variable, a nested `def`, or a module-level function, class,
  or variable — following the language's scoping and `global`.
- Answers `initialize`, `shutdown`, and `exit`; answers any other request with
  `MethodNotFound`; ignores unknown notifications; survives a message it cannot
  handle.

## Layout

| File | |
|---|---|
| `server.bl` | the request loop, documents, diagnostics |
| `protocol.bl` | message framing and JSON-RPC helpers |
| `GAPS.md` | every language gap found while building this, and its status |

`tests/lsp.rs` drives the server over real pipes — framing with multi-byte
text, diagnostic positions, recovery from bad messages, and exit codes.

## Next stages

1. Connect it to VS Code (`GAPS.md`).
2. Go-to-definition across files (`module.name`) and on attributes, which
   needs types; then completion.

Connecting it to VS Code needs a small client in `vscode-blaze/` using
`vscode-languageclient`, which has not been written yet.
