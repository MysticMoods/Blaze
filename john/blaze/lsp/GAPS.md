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

## Fixed in stage two

| Gap | Found by | Fix |
|---|---|---|
| **No undefined-name check.** A misspelt name parsed and failed only when run. | The `elif` bug | `names.rs`: a warning for any name defined nowhere it could be visible, with "did you mean" when exactly one visible name is one edit away. Built never to report a correct program: the whole repository corpus (106 files, the standard library included) is a test that it stays silent |
| **`logging` crashed when writing to a file**: it called an `fs_append` that never existed. | The undefined-name check, on its first run over the standard library | `fs.append_file`; `tests/cases/stdlib_logging_file.bl` |
| **Functions and classes had no source position.** Top-level decorators were desugared into a statement placed at byte 0. | Placing undefined-name warnings in decorators | `FunctionDef.span` and `ClassDef.span` — which document symbols (stage three) need anyway |
| **A swapped pair of letters was not "one edit"**, so `itme` got no suggestion of `item`. | The first undefined-name test | `within_one_edit` counts an adjacent transposition, which also improves `obj.typo` member suggestions |

## Fixed in stage three (document symbols)

| Gap | Found by | Fix |
|---|---|---|
| **A subclass of an imported class inherited nothing.** Bases are written as local names (`Shape` for `shapes.Shape`), and the hierarchy was walked by the written name, which has no methods registered under it. The same for `catch e (C)` and `case C(..)` with an imported `C`. | Refusing undefined bases, which showed an imported base was not undefined but was not working either | Every class-position name resolves to the class it refers to (`VM::resolve_class`), from the main script or from inside a module |
| **Extending an undefined class ran**, as a class with no base. | Open item from stage two | `Base class 'X' of 'Y' not found`, a `NameError`, when the class is first used |
| **`extends module.Base` was a syntax error.** | The same test | Dotted bases parse and resolve |
| **Hard type errors had no location**, so the server pinned them to the top of the file. | Open item from stage one | `check_program` returns a `CheckError` with the span of the field, method, `match`, or innermost statement at fault; the CLI prints `file:line:col` too |

## Stage four (go-to-definition)

No new language gap: the name under the cursor is found by lexing, and resolved
through the function spans and bindings the earlier stages added, so it did not
need positions on expressions after all.

## Stage five (VS Code)

`blaze lsp` runs the server from inside the binary, and `vscode-blaze/` is a
dependency-free client for it. One structural consequence: an embedded script
has no directory, so it cannot `import` a sibling — the server's framing module
was folded into `server.bl`. A way to embed a multi-file Blaze program (a
bundle's sources, or embedded user modules) would lift that.

## Stage six (references and rename)

Built without spans on expressions after all: every identifier token is
resolved to its definition, and the uses are the tokens that resolve to the
same one. Two things the token stream alone hid, both handled in `name_tokens`:
names inside f-string holes (lexed as part of a string), and keyword arguments
(`f(n=1)`), which look like a use of `n` but are not one. Renaming a parameter
that some call passes by keyword is refused, since which function a keyword
belongs to is not known without resolving the call.

## Stage seven (definitions across files)

`module.name`, `from module import name`, and the module's own name now lead
into the module's file. The VM's list of where a module file may be was a
method on `VM`, so it was extracted as `vm::find_module_file` and is now used by
both — the editor cannot disagree with the interpreter about which file an
import reads.

## Stage eight (statements with no effect)

`a == b` where `a = b` was meant, a stray word after a statement, `x + 1` on
its own: each parses (statements need no separator) and silently does nothing.
`names::pointless_statements` reports an expression statement built only from
parts that cannot have an effect, with a "did you mean '='" for a lone `==`.
Calls, attributes (a `@property` may run), indexing, and a lone string (a
docstring) are left alone, and the repository corpus is again the guard that it
reports nothing in working code.

## Stage nine (autocomplete)

`lang.completions` provides completions at the cursor:
- In scope: local variables, parameters, module-level functions, classes, globals, imported names, builtins, and language keywords.
- After a dot (`.`): members of an imported module (`math.`), methods and fields of `self` within a class method, and methods and fields of classes or instantiated objects.
- On `import` lines: standard library modules and sibling `.bl` files.
Comments and string literals are suppressed. `vscode-blaze` registers `registerCompletionItemProvider` with `.` as a trigger character.

## Open

Roughly in the order the next stages will need them.

1. **Expressions carry no source positions.** Every warning is placed on a
   statement, so a `match` reports each problem at the `match`, not at the arm.
   The editor features work around it by lexing; a warning placed on the exact
   expression would need spans on `Expr`.
2. **No incremental text sync.** The server asks for the whole document on every
   change (`textDocumentSync: 1`). Fine for the file sizes Blaze sees today.
3. **`type(x)` of an imported class is `"module.Name"`**, not `"Name"`.
   Accurate, but not what code written against CPython expects.
4. **A module can read its importer's globals.** A name a module uses but never
   defines resolves against the importing program's globals instead of failing.
   Harmless in practice, but not isolation.
5. **Speed.** `lang.check` builds the parser on every call. The interpreter
   is about 2.9× CPython's time on `bench/` (it was 8×); object-heavy code is
   the slowest at about 4×. Not a problem at these sizes.
