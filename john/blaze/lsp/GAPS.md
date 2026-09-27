# Language gaps found by building the language server

The language server is Blaze's first substantial program written *in* Blaze
that is meant to run for hours, talk a real protocol, and span several modules.
Every gap it hit is logged here, with what was done about it. **Open** items are
the input to what gets fixed next.

## Fixed while building stage one

| Gap | Found by | Fix |
|---|---|---|
| **No way to read an exact number of bytes from stdin.** `input()` reads a whole line and trims it; an LSP message body has no newline to stop at. | Reading the first message | `sys.read_bytes(n)`, `sys.read_line()` (keeps the newline; `""` only at end of input), `sys.write(...)` (no newline added), `sys.flush()` |
| **Invalid characters were silently dropped.** Every caller filtered lexer errors out of the token stream, so `x = 10 $ 3` ran as `x = 10` and a bare `3`. | Designing diagnostics | `lexer::invalid_spans`, checked before every parse: `blaze run`/`test`/`fmt`, the REPL, imported modules, f-string holes |
| **Type warnings had no location**, only a message. | Designing diagnostics | Each `Warning` carries its innermost statement's span; the CLI prints `file:line:col` |
| **Tracebacks inside an imported module named the main script** and quoted its lines. | The first multi-file program | Each VM records which file every spliced instruction came from |
| **A module could not call a module it imported** (`Function leaf.f not found`), and values a module created while loading carried the wrong names. Modules ran in a throwaway child VM. | The first multi-file program | Modules run in the importing VM, from namespaced code |
| **Module attributes were a snapshot** taken at import: `mod.counter` never changed after `mod.bump()`. | Keeping server state in a module | The module's namespace dict is the storage for its globals, so reads and writes are live both ways |
| **A class was not equal to itself** (`A == A` and `A is A` were false). | Comparing classes across modules | `Value::Class` compares by name |
| **JSON `null` parsed as `0`**, and SQL `NULL` too. | Checking `json` for JSON-RPC | Both are `nil` |
| **No `elif`.** Worse, `} elif c { }` was not a syntax error: newlines mean nothing to the parser, so it read as the variable `elif`, then `c`, then a set literal, and failed only when run. | The server's dispatch function | `elif` is a keyword, exactly `else if` |

## Open

Roughly in the order the next stages will need them.

1. **No undefined-name check.** The `elif` bug above only surfaced at run time
   because nothing reports a name that is never defined. It is also the most
   useful diagnostic a language server can offer after syntax errors. Needs:
   module-level definitions (including ones after the use, and `global`),
   imports, builtins, and a quiet answer for names a module cannot see.
2. **Hard type errors have no location.** `check_program`'s errors (a
   non-constant field initializer, an `await` outside `async def`, a bad
   pattern) are strings, so the server pins them to the top of the file.
3. **Warnings are placed on a statement, not an expression.** Expressions carry
   no spans. Good enough for squiggles; not for hover or go-to-definition, which
   need expression positions — so stage three (symbols, definitions) needs spans
   on `Expr`, or at least on names.
4. **A statement can run on after a typo.** The `elif` failure mode is general:
   because statements need no separator, a stray identifier often parses as an
   expression statement. An expression statement that is a bare name, or has no
   effect, deserves a warning.
5. **No incremental text sync.** The server asks for the whole document on every
   change (`textDocumentSync: 1`). Fine for the file sizes Blaze sees today.
6. **`type(x)` of an imported class is `"module.Name"`**, not `"Name"`. Accurate,
   but not what code written against CPython expects.
7. **A module can read its importer's globals.** A name a module uses but never
   defines resolves against the importing program's globals instead of failing.
   Harmless in practice, but not isolation.
8. **Speed.** `lang.check` builds the parser on every call, and the interpreter
   is several times slower than CPython. Not yet a problem at stage one's sizes.
