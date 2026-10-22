# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

Blaze is a Python-flavored scripting language (`.bl` files) implemented as a single Rust crate. The crate ships one CLI binary (`blaze`) that contains everything: lexer, parser, typechecker, bytecode compiler, VM, standard library, a C transpiler, a package installer, and a native Win32 GUI editor ("IDLE").

**Cross-platform, with a Windows-only GUI.** The interpreter builds on Windows, Linux, and macOS from a plain `cargo build` — no feature flags.

Windows-only pieces are gated by `#[cfg(windows)]`, not by a Cargo feature, so nothing has to be passed on the command line:

- `native-windows-gui` is declared under `[target.'cfg(windows)'.dependencies]`.
- `idle.rs` (the editor) is `#[cfg(windows)] pub mod idle;` in main.rs; `run_idle_command()` has a `cfg(not(windows))` arm that prints a message and returns failure.
- `stdlib.rs` gates the `tkinter` module, its `nwg` import, and the widget thread-locals.
- `src/bin/blazew.rs` has a `cfg(not(windows))` `main` stub, because Cargo cannot skip a binary target per-platform.
- `build.rs` guards the `winres` call on `CARGO_CFG_TARGET_OS` (the *target*), not `cfg(windows)` (which in a build script describes the *host*).

Anything new that touches the GUI or `std::os::windows` must be gated the same way, or the Linux and macOS CI jobs will fail.

Two optional, default-on features exist so the crate can build without a C toolchain: `sqlite` (bundled SQLite via `rusqlite`) and `http` (`ureq`, which pulls in `ring`). `stdlib::unavailable_reason` turns a missing module into an explanatory error instead of a confusing "module not found".

## Directory layout

The Cargo crate is **not** at the workspace root — it lives at `john/blaze/`. The git repo root is the workspace root, one level above `john/`, and the CI workflow is at `.github/workflows/ci.yml` there — GitHub reads workflows only from the root's `.github/`, so it never ran from `john/.github/`. Run all `cargo` commands from `john/blaze/`.

## Commands

```powershell
cd john\blaze

cargo build                      # debug
cargo build --release            # release (what the installer packages)
cargo run -- run tests\test_math.bl
cargo run                        # no args -> interactive REPL
cargo clippy --all-targets -- -D warnings   # CI runs exactly this
```

`parser.rs` allows `clippy::result_large_err` file-wide: every combinator
closure returns chumsky's `Simple<Token>`, and the lint repeated once per
grammar rule. The backlog is otherwise at zero and CI denies warnings, so a new
lint fails the build; where a lint is wrong for one site, allow it there with a
comment saying why (`LANCZOS_C` keeps its published digits that way).

The `blaze` CLI (see `print_usage` in [main.rs](john/blaze/src/main.rs)):

| Command | Effect |
| --- | --- |
| `blaze run <file>` | lex → parse → typecheck → compile → interpret |
| `blaze compile [target] <file>` | build; default target is `<file>.c` (see [targets.rs](john/blaze/src/targets.rs)) |
| `blaze fmt [--check] <path>...` | reformat `.bl` files in place; `--check` only reports and exits 1 |
| `blaze test` | run every `tests/test_*.bl`; exits 1 if any failed |
| `blaze install <user/repo[/file]>` | fetch a `.bl` into `./blaze_packages/` |
| `blaze idle` | Win32 GUI editor |
| `blaze lsp` | the language server on stdin/stdout, for an editor to start (`lsp/server.bl`, compiled in) |
| `blaze version` | version string |
| `blaze <file.bl>` | legacy shorthand for `run` |

All commands return a `bool` that `main` turns into an exit code, so failures exit 1.
`default-run = "blaze"` in Cargo.toml keeps plain `cargo run` unambiguous despite the
second `blazew` binary.

### Testing

Two layers, and they are not interchangeable:

**`cargo test`** — the real suite. Prefer this.

- `tests/lsp.rs` drives the language server (`blaze lsp`) over pipes (see "The language server").
- `tests/vscode_client.rs` runs the VS Code extension's Node tests against this build, and skips itself when `node` is not installed.
- `tests/examples.rs` runs every program in `examples/` against its committed
  `.out` and fails on any stderr output, so an example that stops working — or
  draws a checker warning — fails the build. `BLESS=1` rewrites those too.
- `tests/cases/*.bl` each have a committed `.out`; [tests/golden.rs](john/blaze/tests/golden.rs) runs the script and diffs stdout byte-for-byte, so a wrong *answer* fails, not just a crash. Cases must be deterministic — no clock, network, or host OS.
- Unit tests live beside the code (`src/lexer.rs`, `src/vm.rs`, and most other modules). The crate is a **library** ([lib.rs](john/blaze/src/lib.rs)) with the `blaze` program as a thin layer over it ([main.rs](john/blaze/src/main.rs): argument handling and the subcommands). Every module is `#[doc(hidden)] pub` so the program can reach it; none of that is a supported interface. `golden.rs` and the other integration tests drive the built binary via `env!("CARGO_BIN_EXE_blaze")`, deliberately: they test what a user runs.
- After an intentional behaviour change: `BLESS=1 cargo test --test golden` rewrites every `.out`. **Read the diff** — blessing blindly enshrines bugs.
- Nine cases carry `# golden: cpython-derived` on the first line. Their `.out` files hold **CPython's** output, not Blaze's, so `BLESS=1` deliberately refuses to touch them and prints why; they are still compared, so a divergence fails the run instead of quietly updating a file. Regenerate them with the scripts in [tests/tools/](john/blaze/tests/tools/) — never by blessing.

**`blaze test`** — runs `tests/test_*.bl`, which load a C library through the FFI and spawn a subprocess. Non-hermetic, so these live outside `tests/cases/`; a hermetic regression script belongs in `tests/cases/` instead, where it runs on all three CI platforms. Each script must `throw` on a wrong answer — the runner only sees whether the script raised, so a printed `FAILED` is a pass. All seven pass on Windows *and* Linux (`test_process.bl` runs `cmd.exe` or `sh` by platform): `test_ffi.bl` picks its library from `sys.platform` (msvcrt, libc.so.6, or libSystem) and calls `abs`, which every C runtime exports and whose answer can actually be checked. CI runs this suite on Windows and Linux; macOS (libSystem) is left out until it has been run once.

```powershell
cd john\blaze
cargo test                              # unit + golden
cargo run -- test                       # host-OS scripts; `tests` path is relative to cwd
cargo run -- run tests\test_ffi.bl      # single script
```

### Checking Windows from Linux

Development also happens on Linux, where no build ever compiles the
`#[cfg(windows)]` code — IDLE, `tkinter`, `blazew` — so a mistake there is
invisible until a Windows build. **`tools/check-windows.sh`** (run from
`john/blaze`) type-checks the whole crate for `x86_64-pc-windows-gnu`, all
targets, default features, with `-D warnings` as CI's Windows job builds. It needs
no root: build scripts compile a little C (`stacker`, bundled SQLite, `ring`), for
which it downloads Zig once into `~/.cache/blaze-tools`; and `build.rs`'s
`windres` is stubbed, since a check never links. It is a *type check* — proof the
code compiles for Windows, not that it runs. A type error planted in `idle.rs`
passes `cargo build` on Linux and fails this, which is the point of it.

### Checking portability from Windows

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) builds and tests on all
three OSes and is the authoritative check. It runs on every push to `origin`
(`github.com/MysticMoods/Blaze`); between pushes, the checks below are what stands
in for it.

**A real Linux build and test run, from Windows, with no root.** This works and has
been done; it found two bugs a Windows-only workflow cannot see. WSL Ubuntu is present
but has no `cc` and no `sudo` password, so the C toolchain comes from Zig, which ships a
complete one in a single tarball:

```bash
# One-off setup inside WSL. rustup needs no root; nor does Zig.
curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
curl -sSL https://ziglang.org/download/0.13.0/zig-linux-x86_64-0.13.0.tar.xz -o /tmp/zig.tar.xz
python3 -c "import lzma,shutil; shutil.copyfileobj(lzma.open('/tmp/zig.tar.xz'), open('/tmp/zig.tar','wb'))"
mkdir -p ~/zig && tar -xf /tmp/zig.tar -C ~/zig --strip-components=1
```

Then a `~/zig/cc` shim of `exec "$HOME/zig/zig" cc "$@"` — which must rewrite
`--target=x86_64-unknown-linux-gnu` to `x86_64-linux-gnu`, since `cc-rs` passes the Rust
triple and Zig rejects the `unknown` vendor. With `CC`, `AR`, and
`CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER` all pointing at it, both
`cargo build --no-default-features` and the **full** build succeed — bundled SQLite and
`ring`'s TLS assembly included — and all 106 tests pass.

Copy the crate into WSL's own filesystem first (`~/blaze-repo`); building over `/mnt/c`
is slow and hits the same OneDrive locking described above. Note that Git Bash mangles
`/mnt/...` paths in arguments, so pass any script to WSL base64-encoded rather than
inline.

Two bugs this found, neither visible from Windows:

- `use std::rc::Rc` in `stdlib.rs` became Windows-only when the tkinter widget tables
  became its only users — an unused-import warning on every other platform.
- `blaze run x.bl | head` **panicked**. Rust's runtime ignores `SIGPIPE`, so writing to
  a closed pipe returns `EPIPE` and `println!` panics; `main` now restores `SIG_DFL`.

A cheaper smoke test that needs nothing installed, though it cannot link and so cannot
run the tests:

```bash
rustup target add x86_64-unknown-linux-gnu
cargo check --no-default-features --target x86_64-unknown-linux-gnu
```

`--no-default-features` is required there: `rusqlite`, `ureq`'s TLS (`ring`), and
`chumsky`'s `spill-stack` (`psm`) all compile C or assembly. **Do not "fix" that by
disabling `chumsky`'s default features.** `spill-stack` is what lets the parser handle
deep nesting; without it, 50 levels of parentheses overflow the stack and abort the
process. With it, 2000 levels parse fine.

When adding a language feature, add a case to `tests/cases/` — that is what stops the next change from silently regressing it.

### Version bumps

Bump `version` in [Cargo.toml](john/blaze/Cargo.toml) only. Everything else reads
`env!("CARGO_PKG_VERSION")` — the `VERSION` const in [main.rs](john/blaze/src/main.rs)
and the About dialog in [idle.rs](john/blaze/src/idle.rs).

### Building under OneDrive

This repo lives in a OneDrive-synced folder. OneDrive locks files in `target/`
mid-build, producing spurious `failed to remove ... (os error 32)` errors that recur
with different hashes each run. Set `CARGO_TARGET_DIR` to a path outside the synced
folder:

```bash
export CARGO_TARGET_DIR=/c/Users/John/AppData/Local/blaze-target
```

**Not under `Temp/`.** Windows' storage-sense cleanup deletes files there while
the build cache still references them, which surfaces as
`couldn't read .../out/bindgen.rs` from `libsqlite3-sys` — a stale `OUT_DIR`
whose contents were swept. `cargo clean -p libsqlite3-sys` recovers it, but
building outside `Temp` avoids it entirely.

## Architecture

### Embedding: `blaze::embed`

[embed.rs](john/blaze/src/embed.rs) is the **one supported interface** for a
program that embeds Blaze; every other module is `#[doc(hidden)]` internals.
An `Engine` is one interpreter with an isolate of its own (`VM::new_isolated`),
so any number can live in one thread. `run(source)` adds to its globals the way
a REPL entry does (it *is* `VM::run_entry`), `eval(expr)` returns a value,
`get`/`set` reach globals, `call(name, args)` calls a function, and
`register(name, closure)` makes a Rust closure callable from Blaze.
`tests/embed.rs` uses it exactly as a host would.

Four decisions it rests on:

1. **Data crosses as `embed::Value`, a plain Rust enum — never as an internal
   `Value`.** An internal value belongs to its isolate's heap; held by the host
   it would be invisible to the collector and cleared while still in use.
   Conversion refuses what has no host form (functions, objects, a structure
   containing itself) with a `TypeError`/`ValueError` rather than mangling it,
   and a range arrives as its elements.
2. **Errors are structured, and nothing is printed.** `Error` carries the
   `Stage` (syntax, check, runtime), Blaze's kind (`KeyError`, a user class's
   name), the message, the line and column, and the traceback. A program that
   does not parse runs no part of itself. A failed `run` or `call` leaves the
   engine usable — the frames are discarded — and what ran before the error
   stands, as in a REPL.
3. **A host function is a hidden `NativeVm` def (`HOST_CALL`)** whose bound
   receiver is an index into `VM::host_functions`, so no new `Value` variant was
   needed. Its `Err(Error::runtime(kind, ..))` is raised in the calling Blaze code
   as that kind, so `catch e (KeyError)` takes it.
4. **Dropping an `Engine` clears its whole heap**, since nothing outside can hold
   an internal value — which reclaims every reference cycle at once.

Building this exposed that an *entry point* running at a nested depth got only
the bare message on failure, since the traceback is built by the outermost
run as an error leaves it. `VM::traceback` is that builder, and `run_entry` and
`Engine::call` now call it before discarding the frames, so the REPL's errors
carry a traceback and a line too.

### The C interface: `capi/`

`john/blaze` is a **workspace**: the interpreter, and `capi/` — the
`blaze-capi` crate, whose library is named `blaze_embed` and builds
`libblaze_embed.so` / `.dylib` / `blaze_embed.dll` and `libblaze_embed.a`, with the
contract in
[capi/include/blaze.h](john/blaze/capi/include/blaze.h). A plain `cargo build`
builds only the interpreter; CI and `tools/check-windows.sh` use `--workspace`.
The one version number is `[workspace.package]` in the root Cargo.toml.

It is a thin layer over `blaze::embed`, shaped like SQLite's and Lua's
interfaces: opaque `blaze_engine*` and `blaze_value*` handles, status codes,
the last error read back from the engine (strings valid until the next call),
host functions as C function pointers with a `void *userdata`, and
`blaze_raise` to raise from one. Rules worth knowing:

- **Nothing unwinds into C.** Every entry point that runs code is wrapped in
  `guard` (`catch_unwind`); unwinding across the boundary is undefined
  behaviour.
- **C-side values are their own type** (`CValue`), not `embed::Value`, so that
  every string — nested ones included — carries a trailing NUL and a pointer
  into one is a C string. Returned values are owned; pointers from
  `blaze_item` and friends are borrowed from their container.
- **The library is not called plain `blaze`.** On Windows a cdylib writes a
  `.pdb` named after itself, and `blaze.pdb` collided with the interpreter's own
  `blaze.exe`'s in the same directory (`LNK1201`), so CI's Windows build failed.
- **A C type and a C function cannot share a name**, which is why the handle
  type is `blaze_interrupter` and the verb is `blaze_interrupt()`. The C
  compiler found that clash in the first version; `rustc` cannot.

Tests: `capi/tests/c_api.rs` builds the library (`cargo test` does not build a
cdylib), compiles `capi/tests/api.c` against the real header and library with
`-Wall -Werror`, and runs it — then again under AddressSanitizer where the
compiler has it, with leak checking on Linux, so a use-after-free, double free,
or leak on either side of the boundary fails the run (a leak planted in
`api.c` is reported). `capi/tests/header.rs` checks that the header and the
library declare exactly the same functions. Skipped on Windows (`api.c` uses
pthreads) and without a C compiler.

### The sandbox

[sandbox.rs](john/blaze/src/sandbox.rs) is what an interpreter may touch and
how much it may use. It lives in the `Isolate`, so native code with no VM in
hand can check it (`sandbox::require`).

**Capabilities** gate every route out: `Files` (`open`, `fs`, `sqlite`, `lang`,
and importing a `.bl` file from disk — the embedded standard library needs
nothing), `Network`, `Processes`, `Ffi`, `Threads` (a spawned thread runs a fresh
interpreter outside this one's limits), `Gui`, `Environment` (`sys.getenv`,
`setenv`, `environ`, `cwd`), and `Stdin` (`input`, `sys.read_line`,
`read_bytes`). A native module's requirement is `Capability::for_module`,
checked at `Import`. A denial is an ordinary `PermissionError` the script may
catch and recover from. **The command line grants everything; an embedded
`Engine` starts with nothing** and the host opts in to each capability.

**Output** needs no capability but goes through `Sandbox::write_output`, which a
host can redirect (`Engine::set_output`); `print`, `input`'s prompt, and
`sys.write` all use it. **`sys.exit` exits the process only when
`exit_process` is set** — the command line's case; in an engine it raises
`SystemExit` to the host.

**Limits** — wall-clock time, steps, call depth, live heap objects — and a
host's `Interrupt` (an `Arc<AtomicBool>`, so another thread can stop a run) are
checked every 1024 instructions, on the collector's cadence, so the hot path
pays nothing. A sleep (`time.sleep`, the `aio` loop) that would outlast the
time limit fails at once, since a sleeping run cannot notice its deadline. The
heap check counts the registry (an upper bound) and collects only once that is
over the limit.

**A limit aborts; it does not raise.** `VM::aborting` is set, and every handler
search on the way out returns at once — no `catch`, no `finally` — because a
limit the script could catch would not be one. Time and step limits stay
exceeded, so they would re-fire anyway; the guard is what holds for an
**interrupt**, which is spent when it fires: caught inside a callback a builtin
runs, it would otherwise be swallowed by a catch-all and the script would run
on for ever. `tests/sandbox.rs` has that case, and with the guard removed it
hangs. Every entry point clears `aborting` and restarts the clock
(`Sandbox::begin_run`), so a limit is per run and the engine stays usable.

`make_error_value` now reads a message written `Kind: text`, for any built-in
kind, as that kind — how native code with no VM raises `PermissionError` or
`TimeoutError` — and the traceback no longer repeats the kind.

### The tree-walk-free pipeline

`blaze run` is a five-stage pipeline, each stage a standalone module with no shared state:

1. **[lexer.rs](john/blaze/src/lexer.rs)** — `logos` derive macro on `enum Token`. Whitespace and `#` comments are `logos::skip`ed, so **the language is whitespace-insensitive**; blocks are `{ }`, and `:` before a block is optional (`.or_not()` everywhere in the parser). **Every caller must check `lexer::invalid_spans` before parsing**: the token stream handed to the parser has lexer errors filtered out, so an invalid character used to *vanish* — `x = 10 $ 3` ran as `x = 10` and a bare `3`. `blaze run`, `blaze test`, `blaze fmt`, the REPL, imported modules, and f-string holes all refuse it now, with a location.
2. **[parser.rs](john/blaze/src/parser.rs)** — `chumsky` combinators over the token stream, producing [ast.rs](john/blaze/src/ast.rs) types. `statement_parser()` is one big `recursive(...)`; precedence is the hand-rolled ladder `unary → power → mul_div → add_sub → comparison → and → or`. `program_parser()` sorts top-level items into `Program { classes, functions, statements }`.
3. **[typechecker.rs](john/blaze/src/typechecker.rs)** — a real gradual checker. `check_program`'s hard errors are `CheckError`s carrying the span of the field, method, `match`, or innermost statement at fault. `collect_warnings` also runs **[names.rs](john/blaze/src/names.rs)**, the undefined-name check, whose one rule is that it must never report a correct program: a name counts as defined if it is bound *anywhere* visible (no use-before-assignment reasoning), builtins are read from a freshly built VM rather than listed, a name any function declares `global` is a module name, and a comprehension's variable belongs to the enclosing scope because Blaze leaks it there. It also holds `pointless_statements` — an expression statement built only from parts that cannot have an effect (`a == b` meant as `a = b`, a stray word), which statements needing no separator otherwise let through silently; calls, attributes (a `@property` may run), indexing, and a lone string are exempt. `the_repository_corpus_has_no_undefined_names_or_pointless_statements` runs both over every `.bl` file in the repo and is the false-positive guard — its first run found a real bug in `src/bl/logging.bl`. A `Warning` carries the span of the innermost *statement* it was raised in (expressions have no spans); `check_body` stamps it on the way out, so the fifteen sites that raise warnings never need to know where they are, and the CLI prints `file:line:col`. `check_program` raises the few *hard* errors (a class field initializer must be constant); `collect_warnings` infers and reports findings that `main` prints and then **ignores**. Type findings never stop a program running, by design. `BlazeType::consistent_with` is gradual typing's consistency relation: `Any ~ T` both ways, and deliberately not transitive, so unannotated code passes through without unifying unrelated types. Unions (`int | str`, `int?`) and flow-sensitive narrowing exist; there are still no generics.
4. **[compiler.rs](john/blaze/src/compiler.rs)** — flattens the AST to a `Vec<Instruction>` (`CompiledProgram`).
5. **[vm.rs](john/blaze/src/vm.rs)** — stack machine over that vector.

`blaze compile` branches off after stage 2 into **[codegen.rs](john/blaze/src/codegen.rs)**, an entirely separate C transpiler that shares only the AST. It emits a `Value`-tagged-union C runtime (the `C_RUNTIME` string constant) plus transpiled functions.

It handles a strict subset: assignment, `if`/`while`/`for`, `return`, `def`, the five arithmetic operators, the six comparisons, and `print`/`len`/`range`. **Everything else is rejected, not lowered.** `unsupported_constructs` walks the AST first and `blaze compile` refuses to write a file if it finds anything, reporting each with a line and column. That check is the backend's whole contract — before it existed, every unhandled arm fell through to `val_nil()`, so a program using classes or `break` produced C that compiled cleanly and did the wrong thing.

Two rules follow:

1. **Adding an arm to `transpile_expr`/`transpile_statement` means removing the matching rejection**, and vice versa. `SUPPORTED_OPS`, `SUPPORTED_COMPARISONS`, and `SUPPORTED_BUILTINS` are the shared lists.
2. **Any comparison arrives as `Expr::Compare`, never `BinaryOp`** — the parser routes even an unchained `a < b` through the chain node. The `BinaryOp` comparison arms were dead for exactly this reason, which meant `if x < 3` emitted `val_nil().int_val` and read an uninitialized union.

`tests/c_backend.rs` holds the two obligations: unsupported input is refused and leaves no `.c` behind, and supported input is transpiled, compiled with a real C compiler, run, and diffed against `blaze run`. The differential test skips itself when no C compiler is on PATH.

Known remaining divergences from the interpreter, all narrow: floats needing exponent notation format differently; the emitted C does not typecheck its operands (`"a" - 1` is nonsense in both, but the interpreter says so); and a zero divisor raises `ZeroDivisionError` in the interpreter but is C arithmetic in the emitted code (`inf` for floats, undefined for integers).

### File resolution and the compile targets

[targets.rs](john/blaze/src/targets.rs) holds both.

`resolve_blaze_file` is the positional-argument rule. It backs `blaze run`,
`blaze compile`, and the bare `blaze app` shorthand — which also means a
mistyped subcommand reaches `Unknown command` only after failing to resolve as a
file. In order:

1. **A name ending in `.bl` is that file and nothing else.**
2. **A native executable loses to its source.** If `app` is an executable and
   `app.bl` exists, `app.bl` runs — the usual case is a script with the binary
   `blaze compile host` built from it beside it.
3. **Otherwise exact first, then `+ ".bl"`.** Exact-first is what keeps a
   source file genuinely called `app` reachable and stops the suffix being
   forced on.

`blaze run` then decides what the resolved file *is*. A `.bl` path is always
source, whatever its bytes. Anything else is, in turn, a bundle (its embedded
script runs in-process), a native executable (launched with the script
arguments, its exit code forwarded), or source.

Two things about executing a binary are deliberate:

- **`executable_format` reads real headers**: ELF's identification block,
  Mach-O's magics (a fat binary also needs a plausible architecture count,
  because a Java class file shares its magic), and for PE the `PE\0\0`
  signature at the offset the DOS header names. The first version accepted any
  file starting `MZ` or containing a NUL — and `MZ = 5` is a legal first line of
  Blaze, and a NUL can sit in a comment. A false positive refuses to run a valid
  script, so every check has to be structural.
- **`run_native` makes the path absolute before launching it.** `Command::new`
  looks a bare name up on `PATH` (`execvp`), so `blaze run date` ran the
  system's `date` rather than `./date`, and a local binary not on `PATH` could
  not be run at all. A path containing a directory is never searched for.

`blaze compile [target] <file>` dispatches on `Target`, and one rule settles the
grammar: **a lone argument is always the filename.** The target keyword is read
only when a second argument follows it, so a script called `host.bl` still
builds with `blaze compile host`.

Every target begins with the same `transpile_to_c`, which runs
`codegen::unsupported_constructs` first. So the subset check happens **once, for
every target, before any toolchain is invoked** — `blaze compile exe` on a
program using classes fails with a line and column and leaves no `.c` behind,
rather than handing a C compiler something that would build cleanly and behave
differently.

`apk` and `dmg` are stubs that say so. They write the C — the part that is
real — then name the missing tool and **exit non-zero**, because an unfinished
target that looks like a success is worse than one that fails.

**`bundle` is the exception to "every target begins with `transpile_to_c`."**
`Target::lowers_to_c` is where that is decided, and `bundle` answers no: it does
not translate the program at all, it ships the interpreter with the script
appended. So it is **not limited to the backend's subset** — classes,
generators, `match`, async, imports, and the whole standard library all work,
because the thing running them is still the VM.

[bundle.rs](john/blaze/src/bundle.rs) is the format:

```text
[ interpreter bytes ][ script source ][ length: u64 LE ][ MAGIC: 16 bytes ]
```

Four things about it are deliberate:

1. **The payload is source, not bytecode.** Bytecode would need a serialization
   format for `Instruction` and `Value` plus a version check — and
   `thread.spawn` re-compiles the main source in each new thread, so the source
   has to be present for threads to work at all. The cost is that the script is
   readable inside the binary: this bundles, it does not obfuscate.
2. **The trailer is at the end and read backwards.** An executable's own length
   is the one offset knowable without parsing PE or ELF headers.
3. **The magic is checked before the length is trusted**, so an ordinary
   `blaze.exe` — whose last bytes are whatever the linker left — reads as
   unbundled rather than as a corrupt payload. A length past `MAX_PAYLOAD` or
   past the file's own size is refused rather than allocated.
4. **The payload check runs first in `main`, before the subcommand.** A bundle
   carries its own program, so `myapp compile x` must reach the *script* as
   arguments, not be read as a `blaze` command. `run_source` is the shared path,
   which is what makes a bundle behave exactly like `blaze run` on the same
   script — `tests/cli.rs` diffs the two outputs.

Two toolchain details worth keeping: MSVC spells everything differently (`/Fe:`,
`/FA`, no `-o`), so `invoke` branches on `is_msvc`; and `cl` is probed last on
Windows because it needs a Developer Command Prompt for its environment, where a
MinGW `gcc` usually just works.

### The formatter

[fmt.rs](john/blaze/src/fmt.rs) is `blaze fmt`, and it works on the **token
stream**, not the AST. Both reasons are properties of the language:

1. The lexer `logos::skip`s comments and no AST node can hold one, so an
   AST printer would delete every comment in the file.
2. `program_parser` **sorts** top-level items into `Program { classes, functions,
   statements }`, so printing the AST back would hoist every `def` above every
   statement.

Working on tokens buys the invariant the module is built around: **the output's
token stream is identical to the input's.** Blaze is whitespace-insensitive, so
the token stream *is* the program — reproducing it exactly is a proof that
formatting cannot change behaviour. `token_stream_is_preserved` checks it over
every `.bl` file in the repo, and `formatting_is_idempotent` and
`comments_are_preserved` do the same for the other two obligations.

**Line breaks are preserved, not chosen.** This is the design decision worth
knowing. A newline means nothing to the parser, so it is pure authorial intent,
and there is no statement terminator from which a formatter could re-derive one:
`async def add(a, b) { return a + b }` stays on one line. What is normalized is
indentation, inter-token spacing, blank lines (at most one, never against a
delimiter), trailing whitespace, and the final newline. Idempotence follows —
the output's line structure is the input's.

**Indentation counts lines, not delimiters**: a line is indented once for
each earlier line that still holds an open bracket, so `f([` — two openers, one
line — indents its contents once, and a line starting with a closer sits where
the line that opened it did (`])` comes back flush).

For the same reason, **a gap of two or more spaces survives** at a normalized
width of two. With no terminator, that gap is the only thing separating two
statements on one line (`global n  n = n + 1`), and collapsing it would leave the
reader nothing.

Four token-level judgements have no syntactic marker and are decided by position;
each has a test:

- **`{` opens a block or a dict/set literal**, and they want opposite spacing
  (`{ return 1 }` against `{1: 2}`). A literal appears where a value is expected,
  a block where one has just finished (`while x {`) or after `else`/`try`/
  `finally`. Wrong only for a dict as the else-arm of a ternary.
- **`=` is an assignment or a keyword argument**, decided by whether the innermost
  open delimiter is a paren: `f(key=neg)` and `def f(n=1)` against `x = 1`.
  Python's rule, and the reason the delimiter stack exists.
- **`:` separates a key or bounds a slice**, likewise from the innermost
  delimiter: `{1: 2}` against `xs[1:2]`.
- **`who (str)` is an annotation, not a call.** Nothing distinguishes it from
  `print (1)`, so a `(` whose contents are type-shaped keeps whatever spacing the
  author gave it and every other `(` is closed up.

It **refuses** rather than guessing: input it cannot lex, and — checked in
`main::run_fmt`, and only for a file that would actually change — input that does
not parse.

Two things it has to handle that the rest of the pipeline never noticed, because
every other caller filters lexer errors out before parsing: a **UTF-8 BOM** (two
files in `tests/` carry one) and **`\r`**, which was missing from the lexer's
whitespace class entirely. CRLF sources therefore produced an error token per
line, invisibly. The line ending written back is whichever the file mostly used,
so a CRLF checkout does not come back as an LF diff.

`blaze fmt --check tests src lsp examples` runs in CI. A generated corpus must therefore be
generated already-formatted — see `tests/tools/gen_callbacks.py`.

### `match` and patterns

`match subject { case p { .. } ... }`. Both words are **hard keywords**, not
Python's soft ones — deciding between a keyword and an identifier from context is
expensive under chumsky's backtracking — so `match` and `case` are no longer
available as variable names.

`ast::Pattern` is a **closed grammar**, deliberately not a reuse of `Expr`. A
pattern is tested and destructured, not evaluated, so `case x` *binds* rather than
comparing against a variable called `x`; sharing the expression parser would have
made that distinction invisible. Supported: literals, capture, `_`, sequence
(with one `...rest` at any position), mapping, class, `|`, `as`, and a guard.

Compilation is jump-threading, not a new control structure. The subject goes into
a temp slot — evaluated **once**, so a side effect cannot happen per-`case` — and
`compile_pattern` emits test-and-bind code, pushing each placeholder jump onto a
`fails` list that the arm patches to the next `case`.

`Instruction::MatchTest(MatchOp)` is the one addition: five checks behind a small
operand rather than five instructions, pushing a bool so the existing
`JumpIfFalse` branches and `optimize_bytecode` needs no new arm. Every test is
**non-raising** — a pattern that does not apply must fall through, which is why
`Len` and `GetProperty` cannot be used for them.

Four rules:

1. **Bindings are written as they match, not staged.** That is what lets a guard
   read them, and it means a half-matched arm can leave a name bound although its
   body never ran. Python behaves the same way.
2. **A trailing comma is what separates `(p)` from `(p,)`**, exactly as for tuple
   *expressions*. Collapsing them turned `(a,)` into a bare capture, which matched
   everything.
3. **`...rest` always binds a list**, even from a tuple — `Instruction::ToList`
   after the slice, because a slice preserves the container type and CPython's
   `*rest` does not.
4. **`true`, `false`, and `nil` match by identity**, via `MatchOp::Singleton`.
   Python's rule for those three literals, and it matters now that `1 == true`:
   `case true` must still not match `1`.

`as` binds looser than `|`: `case "a" | "b" as k` is `("a" | "b") as k`, as in
Python's grammar. It used to bind tighter, which made that pattern a hard error
for binding `k` on one side only.

Divergences from Python, both deliberate: class patterns are **keyword-only**
(there is no `__match_args__`, so `Point(a, b)` has no field order to bind
positionally), and there is no exhaustiveness or unreachability checking — a
`match` with no matching arm simply does nothing, as Python's does.

The typechecker raises **hard** errors for a non-constant mapping key, `|`
alternatives that bind different names, and a name bound twice. Same reasoning as
the decorator rejections: the program says something the compiler cannot honour,
and quietly doing something else is the failure worth an error.

`tests/cases/match_cpython.bl` is generated by `tests/tools/gen_match.py`, which
applies **every** pattern to **every** subject — 1394 pairs — and records
CPython's answer. That is what found the bool/number bug below, and three of the
four rules above.

### async/await and the `aio` event loop

`async def` and `await` needed almost nothing new from the interpreter. **A
coroutine is a suspended frame** — the same `GenState` a generator uses — and
`await e` compiles to the same `Instruction::Yield`. What was missing was only a
*driver*, and [aio.rs](john/blaze/src/aio.rs) is that and nothing more.

The protocol is small: a coroutine yields a **request**, and the loop sends back
an answer. A coroutine → run it as a child task, send its result. An
`aio.sleep(s)` marker → block until then, send nil. A task handle from
`aio.spawn` → wait for it. An `aio.gather` marker → wait for all, send a list.
The markers are ordinary objects, so no `Value` variant was needed for them.

**Named `aio`, not `async`**: `async` is a keyword now, so `import async` would
not parse.

Four things worth knowing:

1. **`Value::Coroutine` exists only to keep the two apart.** It wraps the same
   `Rc<RefCell<GenState>>` a generator does. Without the distinct type a
   coroutine would be iterable and a generator awaitable, and both would silently
   half-work.
2. **`await` outside an `async def` is a hard error**, and so is `yield` inside
   one. Not pedantry: `await` emits the same `Yield`, so an unchecked one would
   quietly make its function a *generator* — calling it would hand back a
   generator instead of running it. The scanner in typechecker.rs is
   **exhaustive on purpose, with no `_` arm**, so a new `Expr` variant fails to
   compile until someone decides what it does. There are no async generators.
3. **`is_async` is read off the declaration, not the emitted code** — the
   opposite of `is_generator`. An `async def` with no `await` is still a
   coroutine, and `await` and `yield` emit the same instruction, so the
   instructions cannot tell them apart.
4. **A task's failure is raised at the `await` waiting for it**, so a `try`
   around an `await` behaves like one around a call. If nobody was waiting it
   comes out of `aio.run`. `pending_error` is cleared before each resume, because
   it carries a thrown value only for a `throw` — a leftover from an earlier task
   would otherwise be re-raised as if this one had thrown it. An internal failure
   becomes the same structured `Error` it would anywhere else, so `e.kind` works.

Concurrency is cooperative and single-threaded, like asyncio's: a task runs until
it awaits, nothing preempts it, and a task that never awaits starves the others.
`thread.spawn` remains the way to use another core.

### Arbitrary-precision integers

An `i64` that overflows **promotes** rather than raising. `Value::BigInt(Rc<BigInt>)`
holds the result, from `num-bigint` — pure Rust, so the `--no-default-features`
build still needs no C toolchain.

**The invariant everything rests on: a `BigInt` never holds a value that fits in
an `i64`.** `Value::integer` is the only constructor and demotes whenever it can.
Two spellings of the same number would make `==` answer differently depending on
how each side was computed, and would strand a dict entry under a key no lookup
could find. Three unit tests pin it; keep them.

Consequences worth knowing:

- **The `i64` fast path is untouched.** `numeric_binop`'s `int_op` returns
  `Ok(None)` for "overflowed, redo this wide" — `Err` stays for a real failure
  like division by zero — so the cost is one predictable branch on a `checked_*`
  that almost never trips. Measured against the previous commit: fib(25) 232 ms
  both ways, a 3M-iteration arithmetic loop 2294 vs 2299 ms.
- **`numeric_pair` is the only place the numeric types meet**, so equality,
  ordering, and arithmetic cannot disagree.
- **A `Big` key can equal an integral `Float`**, and then must hash alike. The
  comparison is exact (`float_eq_bigint`), because rounding the integer to `f64`
  first would call `2^64` and `2^64 + 1` the same number.
- **`type()` is `int` for both.** The promotion is an implementation detail.
- The **lexer keeps a literal's text** and the parser decides its precision;
  it used to reject an over-large literal outright.

Deliberately refused, each with an error that says why: `range` bounds (a `Range`
is three `i64`s, which is what makes `range(10_000_000)` allocate nothing), a
`**` exponent past `u32` (the result would exhaust memory, not merely be slow),
and an index (it *is* an integer, so "must be integer" would be the wrong
complaint). `math` rounds to `f64` and errors only past ~1.8e308.

`json` now round-trips a huge integer exactly, via serde_json's
`arbitrary_precision` feature. It wrote `null` before this, then — once it had a
number to write — rounded it through an `f64`. Both were silent.

`tests/tools/gen_bigints.py` generates 94 CPython-checked expressions, most of
them sitting exactly on the promotion boundary.

### Division and modulo

| | integers | a float on either side |
|---|---|---|
| `/` | true division: `7 / 2 == 3.5`, `6 / 3 == 2.0` | true division: `7 / 2.0 == 3.5` |
| `//` | floors: `-7 // 2 == -4` | floors, as a float: `-7 // 2.0 == -4.0` |
| `%` | takes the divisor's sign: `-7 % 3 == 2` | the same, as a float: `-7 % 2.5 == 0.5` |

All of it matches CPython. Integer `/` used to truncate; it is true division
now, and `int_true_div` makes it **correctly rounded** for integers of any
size, as CPython's is: operands below 2^53 are exact as floats, and beyond that
the quotient is computed in integers to 56+ bits with a sticky bit, leaving one
rounding. (Converting both to `f64` first rounds twice; a 3,400-pair fuzz
against CPython found the difference.) The checker warns where the change
breaks old code — a `/` result as an index, slice bound, or `range()`
argument — and the index error suggests `//`.

`format_float` breaks ties as CPython's repr does. When the neighbouring last
digit also reads back as the same double, the two shortest strings can be
equally far from its exact value (613641474706269.25 prints as `...269.2` in
CPython, `...269.3` from Rust's formatter); `nearest_shortest` takes the nearer,
then the even digit, comparing exactly with big integers. Float `//` and `%` are computed
together by `float_divmod`, a port of CPython's: the remainder starts from an
exact `fmod`, never `a - floor(a / b) * b` — whose quotient rounds before it is
multiplied back, giving `1e300 % 7.0 == 0.0` (the answer is `1.0`) and
`5.0 % inf == nan` (the answer is `5.0`). `tests/cases/float_divmod_cpython.bl`
holds 252 dividend/divisor pairs with CPython's answers.

A zero divisor raises `ZeroDivisionError` from all three operators on every
numeric type, including float `/`, which used to return `inf`. The check lives
in each type's operation inside `numeric_binop`, so a non-number is a
`TypeError` *first*: `"x" // 0` is meaningless whatever the divisor is.

### Float formatting follows Python's thresholds

`format_float` switches to exponent notation once the decimal exponent leaves
`-4..16`, and writes it Python's way (`1e+30`, `1e-07`). Rust's `Display` never
switches, so `1e30` printed as a thirty-one digit string and `1e-5` as
`0.00001`. This was a real divergence, not only a C-backend one.

### Sequences concatenate and repeat

`+` joins two strings, two lists, or two tuples, and `*` repeats any of the three
by an integer count — Python's rules, in either order (`3 * "x"` as well as
`"x" * 3`). Both were missing until the standard library needed them, and the
typechecker already assumed concatenation worked, so `[1] + [2]` reported a type
that the VM then refused to produce.

Three details:

- **A count of zero or less gives an empty sequence**, not an error. That is what
  makes `"-" * width` safe for a computed width.
- **The result is capped**, so `"x" * 10_000_000_000` reports the length it would
  need rather than trying to allocate it.
- **A repeated list shares its elements**, as in Python: `[[0]] * 2` is one inner
  list twice, and appending through either shows in both.

`xs + xs` borrows the same cell twice, so the two operands are borrowed
separately — a single `borrow_mut` would panic rather than raise.

`ord`, `chr`, `hex`, `bin`, and `oct` were added at the same time and for the same
reason: `urllib`'s percent-encoding has to see a character's UTF-8 to encode it.

### A bool is a number

`true` is the integer 1 and `false` is 0, throughout: equality, ordering, and
arithmetic. `numeric_pair` in vm.rs is the single place the three numeric types
meet, so the three cannot drift apart again.

This was **already true of `Key`** and only of `Key` — `1`, `1.0`, and `true` have
always been one dict key. Everywhere else a bool was unrelated to a number, so
`{1: "a", true: "b"}` was a single entry while `1 == true` was false, and
`1 in {true}` disagreed with `1 in [true]` (a set goes through `Key`, a list
through `PartialEq`). `key_tests::value_equality_agrees_with_key_equality` pins
the two together; keep it.

`is` is deliberately **not** affected: identity implies the same type, so
`1 is true` is false. `is_identical` says so explicitly rather than falling
through to `==`, because that fallthrough is what would make the two operators
mean the same thing.

The rest of `is`: lists, dicts, objects, sets, closures, generators, and
iterators are identical only when they are the same allocation. A tuple is a
plain `Vec` with no allocation of its own, so two tuples are identical when their
elements are — `([1], 2) is ([1], 2)` is false, as `[1] is [1]` is. Strings,
bytes, and numbers are immutable and cannot hold a container, so for them
identity is value equality within one type. `tests/cases/identity.bl` pins all
of it.

### Bytes

`Value::Bytes(Rc<Vec<u8>>)` is an immutable sequence of octets, written
`b"..."`. It is a separate type from `Str` because `Value::Str` holds a Rust
`String`, which is *guaranteed* UTF-8 — so it cannot represent a PNG header, a
digest, or a protocol frame at all.

**Indexing yields an integer; slicing yields bytes.** Python 3's asymmetry, and
the point of the type: `b"ab"[0]` is `97` while `"ab"[0]` is `"a"`, so a length
in bytes can never be mistaken for a length in characters. `b[0:1]` is how one
byte comes back *as* bytes.

`Rc<Vec<u8>>`, not `Rc<RefCell<..>>` — bytes are immutable, so there is no
in-place mutation to observe. That is also why they need **no entry in the GC
registries**: an immutable byte string cannot reference a container, so it can
never be part of a cycle. Same reasoning as `Set`.

Three things that had to happen together, each a silent failure on its own:

1. **`Key::Bytes` needs its own hash tag.** Without one it fell into the numeric
   catch-all in `Hash` and hit
   `unreachable!("only a non-integral float reaches here")` — an abort, not an
   error. It also needs its own `PartialEq` arm, or `b"k"` hashes to a bucket
   where nothing compares equal to it and the entry is stranded.
2. **`b"a"` and `"a"` must be different keys**, because they are different types.
   `key_tests::value_equality_agrees_with_key_equality` covers the pair.
3. **`make_iterator` needs the arm as well as `sequence_items`.** The first is
   what a `for` loop uses; having only the second made `list(b"ab")` work while
   `for x in b"ab"` reported that bytes are not iterable.

`b"..."` is lexed by `cook_bytes`, which is `cook_string` plus `\xNN` — the only
way to write a non-printable byte, and the reason a byte string needs its own
cooker. A non-ASCII character written literally contributes its **UTF-8 bytes**;
Python 3 rejects that outright, and accepting it cannot be ambiguous because the
source is already UTF-8.

`str.encode()` and `bytes.decode()` are the conversions, UTF-8 only — a Rust
`String` is already UTF-8, so no other encoding could be produced without a table
this interpreter does not carry. **`decode` refuses invalid UTF-8 rather than
replacing it**, because a replacement character is a corrupted string that looks
fine until something downstream compares it. `encode` was the one missing `str`
method, and it was missing precisely because there was no type for it to return.

`crypto`'s digests take text *or* bytes, which is what makes hashing a file
possible; the result stays a hex string, since that is the form a digest is
compared and logged in. `fs.read_bytes` returns real bytes rather than the list
of boxed integers it used to — a 10 MB file was ten million `Value::Int`s —
while `fs.write_bytes` still accepts either, because scripts were written
against the old return type.

### Dict keys: `instructions::Key`

`Value::Dict` is keyed by `Key`, not `String`. `Value` cannot
be a key itself — it holds an `f64` (neither `Eq` nor `Hash`) and `Rc<RefCell<..>>`
containers, whose contents can change after insertion and would strand an entry under
a hash that no longer matches. `Key` is the closed set of immutable hashable shapes:
`Nil`, `Int`, `Bool`, `Float(u64 bits)`, `Str`, `Bytes`, `Func`, `Big`,
`Tuple(Vec<Key>)`, and `Object`. Anything else is rejected, as Python rejects it —
`Key::of` returns `unhashable type: list`.

**An instance is a key by Python's rule**, decided per class through the MRO:
`__hash__` if it has one; otherwise `__eq__` alone makes it unhashable; otherwise
identity. `Key::Object` carries the instance (so `keys()` gives it back) plus an
`ObjectIdentity` — its address, or its class and what `__hash__` returned — and
`Hash`/`Eq` read only the identity. Three consequences:

- **`__eq__` is never consulted.** A map cannot call back into Blaze, so two keys
  whose `__hash__` agree *are* the same key. Right for every `__hash__` written as
  `hash((self.x, self.y))`; wrong only for a deliberate collision.
- **Only the VM can run `__hash__`**, so `VM::key_of` is how every instruction
  builds a key, and `Key::of` (no VM) reads `HASH_RULES`, a thread-local table
  `refresh_hash_rules` rebuilds whenever classes change. For the plain-function
  builtins (`d.get(p)`, `s.add(p)`), `VM::call_native` runs `__hash__` for their
  arguments first and parks the keys in `PREHASHED` for the call's duration —
  costing one `Cell` read per native call while no class defines `__hash__`.
  Anything still out of reach says so rather than hashing by identity.
- **A key can now reach a container**, so `gc_collect`'s `mark` walks dict keys
  and sets (`mark_key`). `clippy.toml` tells `mutable_key_type` that `Key`'s
  interior mutability is not part of its hash.

**Object fields are `Key::Str`.** Objects and dicts share one representation, so they
also share one GC registry (the isolate's `dicts`). Splitting them would mean a second
registry, and a missed root in `gc_collect` is a silent bug.

Three rules, each of which a test enforces:

1. **`PartialEq` and `Hash` are hand-written and must agree.** `Int`, `Bool`, and an
   integral `Float` all compare equal and must therefore hash identically — Python
   makes `1`, `1.0`, and `true` one key. Breaking the agreement does not fail loudly;
   it strands an entry where no lookup will find it. `instructions::key_tests` checks
   the pairing exhaustively.
2. **An integral float keeps the `Float` variant** rather than folding into `Int`. It
   has to: a `HashMap` retains the *first* key inserted and replaces only the value,
   so `{1.0: "a", 1: "b"}` must still print `{1.0: "b"}`, as CPython does. Unification
   belongs in `Eq`/`Hash`, not in the projection.
3. **NaN compares equal to itself when the bits match.** Numeric equality would say
   `NaN != NaN`, breaking the reflexivity a `HashMap` relies on, and the entry could
   never be read back.
4. **Dictionary equality is structural, not identity.** Two dicts compare equal (`==`)
   if they have identical sizes, keys, and equal corresponding values. `PartialEq`
   guards against cyclic containers (`d["self"] = d`) via thread-local pair tracking
   to prevent infinite recursion.

`Key::from_owned` is the moving constructor. Every dict instruction pops its index off
the stack and therefore owns it; using `Key::of` there instead costs a heap allocation
per lookup, measured at 7% on a tight `d["k"]` loop. `dict_from_strings` goes the other
way, for the places that are string-keyed by construction — stdlib module namespaces,
JSON objects, a module's globals.

**A dict keeps insertion order**, as Python's has since 3.7: printing, iteration,
`keys()`/`values()`/`items()`, `popitem` (last in, first out), and JSON (serde_json's
`preserve_order`) all follow it. `FieldMap` keeps the order in both its forms. `Ord`
on `Key` remains for *sets*, whose order Python leaves unspecified and Blaze sorts. It
groups by type — nil, numbers, strings, tuples — and compares numbers numerically
rather than by bit pattern.

Measured cost of all this versus the string-keyed version: **+3.9%** on a tight
string-keyed dict loop, **+1.6%** on property access. Worth it to have the feature at
all, but do not add per-lookup work casually.

### `FieldMap`: small maps are lists

A dict's and an object's storage is [fieldmap.rs](john/blaze/src/fieldmap.rs)'s
`FieldMap`: a plain list of pairs up to 8 entries, a `HashMap` beyond. An
object has a few fields, and comparing a few short names beats computing one
SipHash — every `self.x` used to hash — so object-heavy code ran 13% faster,
and a large dict still gets O(1) lookups and SipHash's flooding resistance.

It offers the subset of `HashMap`'s API the interpreter uses, with the same
meaning, so code cannot tell the forms apart. Two rules hold in both forms:
`insert` on an equal key keeps the *first* key's spelling (`{1.0: "a", 1: "b"}`
is `{1.0: "b"}`), and iteration is in insertion order (see "Dict keys"). A faster
hasher (ahash) was tried first and measured slower overall; this was not.

### Sets

`Value::Set` is `Rc<RefCell<HashSet<Key>>>` — reference semantics and in-place
mutation like Python's, and membership is a hash lookup rather than the linear scan
over a `Vec<Value>` it used to be.

Storing `Key` rather than `Value` means a set reaches a container only through an
instance key (`Key::Object`). Sets therefore need no entry in
the collector's registries — nothing is ever cleared *from* one — but
`gc_collect`'s `mark` walks them, since the instance a key holds is reachable
through nothing else. `format_value` still needs no cycle guard for them: an
instance prints as `<object C>`, without descending.

Three places commit to an order Python leaves unspecified — display, iteration
(`sequence_items`), and `pop`, which takes the smallest element. All sorted: a
language with golden tests cannot have output that varies between runs.

`|`, `&`, `-`, and `^` are the set algebra when *either* operand is a set, and
`<=`/`<`/`>=`/`>` are subset and superset. Those comparisons cannot go through
`compare_values`: sets are only partially ordered, so `{1}` and `{2}` are neither
equal nor is one less than the other, and an `Ordering` has no way to say so —
`set_relation` handles them instead. The methods accept any iterable
(`a.union([1, 2])`), the operators require two sets, matching Python.

### Value representation

**String literals take every Python spelling Blaze has a use for**: either
quote, triple quotes (scanned by `lexer::triple_quoted`, since a regex for them
is fragile around escapes — Logos takes the longest match, so `"""` beats the
empty string `""`), and `r` raw strings, which skip `cook_inner` entirely. An
unclosed literal is reported as "unterminated string literal"
(`lexer::describe_invalid`), not as an unrecognized quote.

`Value::Str` holds the **cooked** string — no surrounding quotes. `cook_string` in
[lexer.rs](john/blaze/src/lexer.rs) is the single place delimiters are stripped and
escapes (`\n`, `\t`, `\r`, `\0`, `\a`, `\b`, `\f`, `\v`, `\\`, `\"`, `\'`, and the
numeric `\xNN`, `\uNNNN`, `\UNNNNNNNN`) are resolved; an unrecognized escape keeps
its backslash, as in Python. `repr` escapes the other way: a nested string shows its
control characters as `\n`, `\t`, `\xNN`, so it always reads back as one value. Do not re-add `trim_matches('"')` anywhere — an earlier
design stored the quotes inline and required ~44 such calls.

`Value::List` is `Rc<RefCell<Vec<Value>>>`, giving lists **reference semantics** like
Python: `b = a` aliases, and in-place mutation through `append`/`pop`/`xs[i] = v` is
visible through every binding. Build them with `Value::new_list`. `Tuple` and `Set` are
still plain `Vec<Value>` (immutable by construction).

`Value::Nil` is the unit value. Every function returns something — the compiler appends
`Push(Nil); Return` to each function and method body — so a caller can always pop
exactly one value.

`format_value` guards against cycles with a thread-local set of the container
addresses currently being rendered, so a structure containing itself prints
`[...]` or `{...}` as CPython does. Without it, `d["self"] = d; print(d)` recursed
until the stack overflowed and **aborted the process** — not a catchable error.
`RenderGuard` pops on `Drop`, because a leaked entry would make a later,
unrelated print elide a container that is not recursive at all.

Use `format_value(v, nested)` in [instructions.rs](john/blaze/src/instructions.rs) for
any user-facing rendering; it is what `print` and `str()` both call. A dict prints in
insertion order, a set sorted.

### Bytecode layout and the `spans` parallel array

`compile_to_bytecode` lays instructions out as: global statements → `Halt` → each function body → `Return` → each class method body → `Return`. Functions and methods are recorded as *start indices* into the same flat vector (`functions: HashMap<String, usize>`); methods are keyed `"ClassName.methodName"`.

`instructions` and `instruction_spans` are **parallel arrays** — every `program.push(...)` must be matched by a `spans.push(...)`, because the VM's traceback builder indexes spans by `pc`. `optimize_bytecode` (a peephole pass that deletes `Push;Pop` and `Load;Pop` pairs) rebuilds both arrays and then rewrites every `Jump`/`JumpIfFalse`/`JumpIfTrue`/`SetupTry` target, plus all function and method start indices, through an `index_map`.

Two rules when touching that pass:

1. Any new jump-carrying instruction must be added to the rewrite `match`, or its target will dangle.
2. The pass first collects every jump target into a `HashSet` and refuses to delete a pair that contains one. Without this, removing a `Push;Pop` that a jump lands on silently relocates the landing site — which leaks the operand of a short-circuited `and`/`or`.

### Names, scoping, and calls

[resolver.rs](john/blaze/src/resolver.rs) runs before codegen and assigns every
function-local a **slot index**. The rule matches Python: a name assigned anywhere in a
function body is local to it unless it appears in a `global` declaration.

Two storage classes, and the compiler picks between them via `compiler::Scope`:

- **Function locals** → **the operand stack itself**, `VM::stack[base..base +
  locals]` for the running frame (`Frame::base`, `Frame::locals`), reached by
  `LoadLocal(u16)` / `StoreLocal(u16)`. Parameters occupy slots `0..params.len()`
  (then the vararg), so `bind_arguments` fills them positionally. This is
  CPython's layout: a call's arguments are already where the callee's first
  slots belong, so the fast call paths allocate and move nothing, and a return
  pops its result, truncates the stack to `base`, and pushes the result back.
  Three rules hold it together. **`VM::frame_base` caches the running frame's
  base** and every change to `frames` must be followed by `sync_base` -- the
  fast reads `debug_assert` that the two agree, so a missed one fails the test
  suite (deleting one sync fails the goldens). **A suspended generator's frame
  is detached**: its locals are the start of `GenState::stack` and its `base` is
  relative to that slice; `resume_with` makes it absolute and suspension makes
  it relative again. And **an error path that drops frames must drop their part
  of the stack too** -- every one restores a saved stack length or reaches a
  handler that truncates to its own depth. The fast paths check a slot only
  against the stack's bounds, not the frame's count of locals (`fast_local`);
  checking both cost 5% on a tight loop, and the general arm still reports a
  slot past the count as an error. Measured: a call costs 21% fewer machine
  instructions, fib runs 29% faster.
- **Module-level bindings** → `VM::globals`, reached by `LoadGlobal(name)` /
  `StoreGlobal(name)`. Module level stays name-keyed on purpose: `import` enumerates a
  module's globals by name, and the REPL adds bindings one entry at a time.

Compiler temporaries (the `for` counter, the saved middle operand of `a < b < c`) come
from `Scope::temp`, which allocates an *unnamed* slot inside a function — so it can
never collide with user code — and falls back to a reserved name at module level.

`global x` is resolved entirely at compile time: the resolver simply withholds a slot,
so assignments emit `StoreGlobal`. `Instruction::DeclareGlobal` is now a runtime no-op.

**If you add a new root for values, add it to `gc_collect`.** Moving globals out of
`frames[0]` briefly made every global dict collectable, because the mark phase still
only walked frames and the stack. A unit test caught it; keep that test.

A user function loads as
`Value::Str(name)`, and `CallDynamic` dispatches on the callee's variant:
`NativeFunction` (Rust fn pointer), `NativeVm` (a builtin that needs the VM),
`BoundNative` (a builtin with its receiver bound), `BoundMethod` (injects the
receiver into the first parameter — `self` is positional), `Closure`, or
`Value::Function` (a name looked up in `self.functions`). Anything else reports
`'<type>' object is not callable`.

**`f(*xs)` is `Args::Spread`, not a second call instruction.** A call's operand
count is baked into `CallDynamic` at compile time, which is the whole reason
spread needed anything new. Rather than duplicate the ~250 lines of callee
dispatch, `CallDynamic`'s first operand became `Args::Fixed(n)` or
`Args::Spread(keywords)`; only the handful of lines that gather the operands
differ. Under `Spread` the positional arguments arrive as **one list**, built by
`compile_spread_arguments` from a `MakeList` per run of ordinary arguments, a
`ToList` per `*xs`, and the `Add` that already concatenates lists.

Four things about it:

1. **`ToList` uses `iterable_to_vec`, not `sequence_items`.** Spreading a
   generator or a lazy `map` is exactly what people write, and the narrow
   definition of iterable cannot drain either. The match-pattern `...rest` that
   also emits `ToList` only ever holds a slice, so nothing is lost there.
2. **`new P(*args)` compiles to the callable-class path.** `Instantiate` bakes
   its own count in too, and both routes converge on `new_instance`, so
   rewriting costs a global load and changes nothing.
3. **The resolver has to walk into a spread.** Its `collect_expr_names` ends in a
   `_ => {}`, so `g(*xs)` inside a nested `def` resolved `xs` as a global and
   died with `Var xs not found` — the same failure the `yield` arm exists to
   prevent, and just as remote from its cause.
4. **Every arity and argument-type check stands down when a call spreads.**
   Neither the count nor the position of any argument is known, so checking
   either would report correct programs.
5. **`f(**d)` is `Args::SpreadMap`, and its keyword *names* come from the dict
   at run time** — so they cannot come from the instruction, which is where
   every other call's names live. The dict is popped above the literal keyword
   values, its entries are appended in the dict's insertion order, as Python
   passes them, and a name already
   given literally is an error rather than a silent overwrite. A `**d` is
   required to be the **last** argument written, because it contributes to the
   keyword set whatever follows it.

### The class model in the typechecker

`collect_warnings` runs `build_classes` first, so every class's shape is known
before any body is checked — a method may call one defined later, and a class may
extend one declared after it.

**Blaze has no field declarations, so an assignment is the declaration.** A
class's fields come from its class-level initializers *and* from every
`something.field = ...` in the program, because Blaze lets a field be added from
outside the class exactly as Python does. Collecting only `self.x = ...` would
report every such program as accessing a member that does not exist.

That collection is deliberately split in two, and the split is the subtle part:

- **A class's own methods are the authority on what a field holds.**
- **An assignment from outside may only *introduce* a name**, never widen one.

Merging them would let `r.w = "oops"` join `int` with `str` into `Any` and so
silence the very warning it should raise. `build_classes` keeps `discovered` and
`external` apart for that reason, and applies them in that order.

Four things the model then makes checkable, none of which was before:

1. `obj.typo` — reported, with the nearest real member named when one is a single
   edit away.
2. A field's type flows to its use, so `n: int = r.label` is caught.
3. `obj.method(...)` arity, with `self` discounted so the count is the one the
   caller wrote; and `Class(...)`/`new Class(...)` against `init`.
4. Writing to a `@property` with no `@x.setter` — the VM raises there, so the
   program is wrong however it is spelled.

Two rules keep it quiet on code it cannot see. `Member` distinguishes
`Field`/`Property`/`Method` because reading a property *calls* it, so its type is
the return type rather than a function. And `fully_known` suppresses every
unknown-member warning for a class whose hierarchy reaches something the checker
never saw — extending an imported class means members it cannot enumerate, and
guessing there is noise. The lookup walks `extends` depth-first rather than
re-implementing C3: the two differ only in which of several *equally named*
members wins, and a slightly wrong type in a warning is cheaper than a second MRO
drifting from the real one in `vm.rs`.

The 21 standard-library modules in `src/bl/` are the regression corpus — they are
class-heavy Blaze written without any of this, and they produce **zero**
warnings.

### Unions, optionals, and narrowing

`BlazeType::Union(Vec<BlazeType>)` is what `join` used to collapse to `Any`.
Written `int | str`, and `int?` for the overwhelmingly common `T | nil`.

**The invariant everything rests on: a union is flat, deduplicated, canonically
ordered, contains no `Any`, and has at least two members.** `BlazeType::union` is
the only constructor and enforces all five. `PartialEq` on a `Vec` is
order-sensitive, so without a canonical order `int | str` and `str | int` would
be different types — they would fail `consistent_with`'s equality fallback and
produce a warning saying a type is not consistent with itself. Ordering is by
`render()`, with `Nil` forced last so an optional reads `int?` rather than
putting the nil first.

Consistency follows subtyping's two rules, and **the asymmetry is the point**: a
union *supplied* must fit on every branch, since any of them may be the value
that arrives; a union *wanted* needs only one branch to accept. So `int` fits
`int | str` and `int | str` does not fit `int`.

`join` still merges structurally first — two lists join to a list of the joined
element, not to `list[int] | list[str]` — because the merged form is the one a
caller can keep indexing. Only types with no shared shape become a union.

**`nil` is its own type now**, where it used to infer as `Any`. That single line
is what makes any of this reachable by inference rather than only by annotation,
and it was `Any` before precisely because there was nowhere for "int or nil" to
go.

Narrowing (`narrowings` in typechecker.rs) reads a condition for what it proves,
and applies it to the `if` body, the `else` arm, and both operands of a
short-circuit. Recognised: `x != nil` and `x == nil` in either operand order,
`type(x) == "int"` (or `== int`, unless a local has taken the name), a bare
`if x`, `not`, and `and`/`or`. Five rules:

1. **An unrecognised condition narrows nothing.** No guessing — an unfamiliar
   guard leaves the checker exactly as imprecise as it was before narrowing
   existed.
2. **`and` proves both branches where it held and nothing where it failed**;
   `or` is the mirror. Either operand may have been the cause of a failure.
3. **A bare `if x` proves non-nil only on the true side.** `0`, `""`, and `[]`
   are falsy without being nil.
4. **A guard clause keeps its negative.** `if x == nil { return }` — checked by
   `always_exits` — means everything below is reached only where the test
   failed, so the refinement outlives the block rather than being undone with
   it.
5. **A name the branch reassigned keeps what the branch gave it.** `unrefine`
   restores only where the narrowed type is still in place, because a real
   binding is more recent than either the narrowed or the original type.

`self.x = nil`, in a class body or in `init`, is how a language with no field
declarations spells an optional field. It declares the field *may* be absent,
not that it is always nil, so whatever is stored later is the other half of the
type. This is the **one** case where an assignment from outside the class may
widen a field, and it is safe for the reason the general rule is not: the result
is `T?` rather than `Any`, so a later assignment of an unrelated type is still
reported. Without it every `node.next = other` on a nil-initialized field reads
as a type error.

The `src/bl/` corpus still produces **zero** warnings, which is the evidence
there are no false positives — it is 4,600 lines of linked structures and
optional fields written years before any of this existed.

### Properties and method decorators

Classes are built **entirely at compile time** — `program.classes` holds finished
`Value::Class`es — so there is no runtime step in which a decorator could run. That
single fact decides what is possible: only *declarative* decorators, the ones that
change how a method is *reached* rather than wrapping it.

Four are supported: `@property`, `@<name>.setter`, `@staticmethod`, `@classmethod`.
`classify_method_decorator` in compiler.rs is the one place their shapes are
spelled out, so the typechecker's rejection and the compiler's marking cannot
drift. Anything else is a **hard typechecker error**, not a silent no-op: a dropped
decorator changes what the program means with no diagnostic, which is the failure
mode the C backend had before it learned to refuse what it could not lower.

`@memoize` is the instructive case. Applying it lazily on each attribute access
*would* run, but the memoizer would get a fresh cache every time — so it is refused
rather than done subtly wrongly.

Mechanics:

- `CompiledProgram::method_kinds` maps a **mangled** name to its `MethodKind`, so
  `find_method`'s result can be classified after the MRO walk. Inheritance therefore
  works for free.
- A setter is registered as `Class.area#setter`. `#` starts a comment in Blaze, so no
  source identifier can contain it — that is what stops the setter colliding with the
  getter it shares a name with.
- **`SetProperty` must check for a property before storing a field.** `GetProperty`
  looks at fields *first*, so writing a field named like a property would shadow the
  getter permanently. A property with no setter therefore raises rather than
  silently becoming a field.
- `@classmethod` binds through `Value::BoundClassMethod(class, mangled)`, carrying
  the *receiver's actual* class so a subclass's classmethod constructs the subclass.
  The class value is looked up in globals when called, where classes live for the
  whole run.
- **A `Value::Class` is callable**, so `Rect(3, 4)` works alongside `new Rect(3, 4)`.
  That is not sugar for its own sake: `cls(...)` is the entire reason to have a
  classmethod, and a class reached as a value has no `new` keyword to attach.
  `new_instance` holds the field-seeding both paths share — a missed base class means
  a field quietly absent, and a missed `deep_copy` means instances sharing a mutable
  default.

Absent: a decorator that wraps a method, and `@property` on anything but a method.

### Class attributes

`count = 0` in a class body is a **class attribute**, stored in the class's
`fields` — an `Rc<RefCell<..>>` shared by every copy of the class value, so
`C.count += 1` from anywhere is seen everywhere. `C.x` reads it through the MRO;
`C.x = v` writes the class's *own* table, never a base's, as Python does, and
clears the instance templates so later instances start from the new value.

Instances still get **their own copy** of each attribute when constructed (the
deliberate guarantee that no two instances share a mutable default), and an
instance missing a name falls back to the class — which is what makes
`C.added_later = 1; old_instance.added_later` work. The one divergence: an
instance made *before* `C.x` changed keeps the value it was seeded with, where
Python's would read the class's current one.

### Type objects

`type(x)` returns a **type object**: an instance's class, or a `Value::Type`
holding Python's name for a built-in type (`int`, `str`, `NoneType`,
`function`, ...; `python_type_name`). The globals `int`, `float`, `bool`, `str`,
`list`, `tuple`, `set`, `dict`, `bytes`, and `range` *are* those type objects —
`VM::new` moves each constructor into `VM::type_ctors`, and calling a `Type`
calls it (`CallDynamic` and `call_value` both redirect). So `type(3) == int`,
`type(3) is int`, `type(x).__name__`, `type(self)(...)`, `{int: ..}`, and
`str.lower` as an unbound method all work, and a type prints as Python's does:
`<class 'int'>`, `<class '__main__.P'>`.

**A type still equals its name**, Python's or the one Blaze's `type()` used to
return (`blaze_type_alias`: `"string"`, `"nil"`, `"class"`, `"builtin"`), and a
class equals its name — so `type(x) == "int"` and `type(x) == "string"`, which
predate type objects and fill the standard library, keep working. That equality
is deliberately *not* carried into `Key`: `Key::Type` is its own key, as a type
is in Python, so `{int: 1}` and `{"int": 1}` are different dicts. A built-in
error's type is its `kind`, so `type(e).__name__` is `"ValueError"`.

### Exceptions, parameters, and files, the Python way

- **Bare `raise`** re-throws what the innermost `catch`/`except` caught, read from
  that clause's hidden temporary (`Loops::handling`) — so rebinding `e` inside the
  clause changes nothing, as in Python. Outside any clause it is
  `RuntimeError: No active exception to reraise`. Like `return`, it takes the next
  expression as its operand if one follows on any line.
- **Keyword-only parameters**: anything after `*args` or a bare `*`.
  `FunctionDef::kwonly` and `FunctionSignature::kwonly` count them from the end of
  `params`; they occupy ordinary slots, and `bind_arguments` simply stops the
  positional fill before them. A required one may follow a defaulted positional.
  `order_params` in the parser checks the list's order with specific errors.
- **`open()` returns a file object** ([files.rs](john/blaze/src/files.rs)): an
  instance of `_io.TextIOWrapper`, a class name no source can declare (it contains
  a `.`), with `name`/`mode`/`closed` fields and `read`, `readline`, `readlines`,
  `write`, `writelines`, `seek`, `tell`, `flush`, `close`. It iterates over its
  lines, closes at the end of a `with`, reads `bytes` in a `b` mode, and accepts
  `encoding=` (text is always UTF-8). Failures are typed — `FileNotFoundError`,
  `PermissionError`, `FileExistsError`, `IsADirectoryError` under `OSError`, which
  sits under `IOError` so `catch e (IOError)` takes them all — and a closed file
  raises `ValueError`. The free `read(f)`, `write(f, s)`, `close(f)` are the same
  defs.

### More Python, mostly desugared

Each of these is either a parser desugaring (so no later pass has anything new
to walk) or a one-place runtime change:

- **`assert` raises `AssertionError`** (built by calling the constructor); it
  used to throw its message as a bare string, which no typed `catch` took.
- **Unpacking in literals**: `[*a, b]` compiles as a spread call's argument
  list does; `(*a, b)` and `{*a}` are `tuple#builtin([...])` and
  `set#builtin([...])`; `{**d, "k": v}` is `dict#merge(d, {"k": v})`, later keys
  winning. The `#` names cannot be spelled or rebound by a program.
- **Reflected operators**: `dispatch_binary` tries `a.__add__(b)`, then
  `b.__radd__(a)` — for `+ - * / // % **`. Blaze has no `NotImplemented`, so only
  an *absent* method falls through. `sum` folds anything with `+` when an item
  is not a number (`add_any`), refusing strings as Python does.
- **`else` on `for`/`while`/`try`**: `loop_with_else` sets a hidden flag that each
  of the loop's own `break`s clears (`flag_breaks` does not enter nested loops or
  defs), then tests it. `try`/`else` becomes an inner `try` whose body ends by
  setting an `ok` flag, the test, and the original `finally` around both — so an
  error in the `else` escapes the `try`'s own handlers but still runs `finally`.
  Several statements where the grammar has room for one are grouped as
  `if true { .. }`, which is transparent because Blaze scopes by function.
- **`:=`** is `Expr::Walrus`, a real expression (`while (x := next(it, nil))`
  re-evaluates each time, which no hoisting could). Its name is collected with the
  comprehension variables, which already are "names bound inside an expression":
  local to the enclosing function. `return a, b` returns a tuple.
- **`with a as x, b as y`** nests, `a` entered first and exited last.
- **`next(it, nil)`** returns nil: its default is variadic, like `getattr`'s,
  because a `NativeVmDef` pads omitted arguments with nil.
- **`typing`**: annotations take `List[int]`, `Optional[T]`, `Union[..]`,
  `Callable[[A], R]`, `Tuple[int, ...]`, `None`, dotted names, and string forward
  references; the protocols (`Iterable`, `Sequence`, ...) read as `Any`. The
  checker erases any annotation naming no class the program defines to `Any`
  (`erase_unknown_types`) — a `TypeVar`, an alias, an imported class — since
  treating it as a class would report every correct use. `src/bl/typing.bl`
  makes the imports succeed; its names subscript to themselves, so an alias like
  `Vector = List[float]` evaluates. `self.x: T = v` reads past the annotation,
  and a subscripted base (`Generic[T]`) names the plain class.
- **`@dataclass`** is [dataclass.rs](john/blaze/src/dataclass.rs), a pass over
  the parsed program: from the annotated fields (`ClassDef::annotated`, base
  dataclasses' first) it writes `init`, `__repr__`, `__eq__`, and with
  `frozen=True` `__hash__`, with `order=True` the four comparisons — skipping any
  the class defines, calling `__post_init__`. A non-constant default or
  `field(default_factory=f)` is computed per instance (the parameter defaults to
  nil). `@functools.total_ordering` is applied the same way. **Every other class
  decorator is a parse error**, for the reason method decorators are refused.

### Attributes by name: `getattr`, `setattr`, `hasattr`

`GetProperty` and `SetProperty` are `VM::push_attribute` and
`VM::set_attribute`, and the three builtins in
[callbacks.rs](john/blaze/src/callbacks.rs) call the same two methods. That is
the whole design: **there is one definition of attribute access**, so a
computed name reaches fields, bound methods, a `@property` (which runs), a
classmethod, a module member, a dict key, and a built-in type's method exactly
as the dotted form does. It was possible once properties were found to be called
re-entrantly (`call_dunder_value`) rather than by pushing a frame — neither arm
touches `pc`, so either can run from a builtin.

Two details:

- **`getattr`'s default is variadic** (`*default`), because a `NativeVmDef`
  pads omitted arguments with `nil`: `getattr(o, "x", nil)` must answer `nil`,
  where `getattr(o, "x")` raises.
- **Only an `AttributeError` is absorbed** by a default or by `hasattr`, judged
  by `error_lineage_of` on the thrown value or the classified message. A
  property whose getter raises anything else still raises, as in Python 3 — and
  an absorbed thrown value is cleared from `pending_error`, or a later unrelated
  error would re-raise it. "Property x not found" is classified as
  `AttributeError` for this reason; it was `NameError`.

### Iteration

`for` compiles to two instructions and nothing else:

```
<iterable>; GetIter; StoreLocal iter
start:  LoadLocal iter; ForIter(end); StoreLocal loop_var
        <body>
        Jump start
end:
```

`GetIter` is Python's `iter()`; `ForIter` either pushes the next value or jumps to
the loop exit. The iterator carries its own position, which has three consequences
worth knowing:

1. **It is 2× faster than what it replaced.** The old `for` was an index loop that
   re-ran `Len`, `Lt`, `JumpIfFalse`, two loads, `Index`, and a four-instruction
   counter bump every step — about fourteen instructions of overhead against
   `ForIter`'s one. Measured: a 2M-iteration `for` went 1772 ms → 820 ms, a 10M
   range 8384 ms → 3532 ms.
2. **`continue` jumps to the loop head.** There is no counter to bump, so the
   hazard the old loop had — patching `continue` to the head skipped the increment
   and hung — cannot recur.
3. **A partly-consumed iterator resumes.** `next(it)` then `for x in it` picks up
   where it stopped, and `iter(it)` is `it`, as in Python.

The iterator is parked in a slot rather than left on the stack, so `break` cannot
walk out of the loop leaving an orphan operand.

`VM::make_iterator` decides the protocol, and the order is the protocol:
`__iter__` (called **once** — the usual `return self` means re-deriving an iterator
from its result never terminates), then `__next__`, then the `__len__`/`__getitem__`
pair Blaze required before this existed. Old classes keep working; new ones can use
Python's. Exhaustion travels as an exception: `throw StopIteration`, where
`StopIteration` is a pre-made error value in globals, because Blaze has no exception
hierarchy to subclass.

Two rules:

- **`Value::Iterator` is a GC root.** A live loop holds its sequence only through
  the iterator, so a missing arm in `mark` clears the list mid-iteration — a silent
  wrong answer, not a crash. There is a unit test; keep it.
- **Never hold the iterator's `RefCell` borrow across a callback.** `__next__` is
  arbitrary Blaze code and may touch the same iterator. `advance_iterator` decides
  what kind of step to take while borrowed and performs it after releasing.

### Generators

A function whose body contains `yield` does not run when called: it builds a
`Value::Generator` holding the frame. `is_generator` is read off the *emitted code*
(`instructions[body_start..].iter().any(|i| matches!(i, Instruction::Yield))`) rather
than by walking the AST — a nested `def` is compiled out-of-line through `pending`,
so its `yield` lands outside the range and cannot make the enclosing function a
generator by mistake.

Suspending is cheap because frames were already heap-allocated: `Instruction::Yield`
**pops its own frame** and stashes it in `VM::suspended`, alongside the yielded value
in `VM::yielded`. That choice is deliberate — popping the frame means the dispatch
loop's existing "have we unwound to `base_depth`?" check ends the run, so no
per-instruction flag is needed. The first attempt used one and cost 7%.

`GenState` holds the frame **and its own slice of the operand stack**, because a
`yield` can suspend part-way through an expression (`total + (yield total) * 10`) and
those operands must come back. `resume_generator` splices that slice onto
`self.stack`, pushes the frame, runs to the next `Yield` or `Return`, and takes back
everything above the base.

`yield` is an expression, so `x = yield v` binds whatever `send(gen, x)` passes in;
plain iteration sends nil. The operand is **required** — Blaze ignores newlines, so a
bare `yield` would swallow the next statement. Write `yield nil`.

Four rules:

1. **A suspended generator is a GC root of its own kind.** Its frame is not on the
   frame stack, which is all the collector walks, so `mark_generator` walks the
   frame's cells and captures, its pending return, and its saved stack -- which
   begins with its locals. Without it,
   every local of every suspended generator is collectable — a silent wrong answer.
   The `seen` insert on the `GenState` pointer is the cycle guard: a generator can
   reach itself through one of its own locals.
2. **`running` guards re-entry.** `def g() { yield next(me) }` where `me` is `g`'s own
   generator would otherwise resume a frame already on the frame stack and corrupt
   its slots.
3. **Every AST-walking pass needs the `Yield` arm, including the resolver's.** A
   variable referenced *only* inside a `yield` was invisible to
   `collect_expr_names`, so capture analysis called it a global and a generator
   closure lost it. The failure surfaced far from the cause.
4. **A finished generator is inert, not an error.** Iterating one twice yields nothing
   the second time, as in Python. A body that raises is finished too.

The protocol is complete: `gen.send(v)`, `gen.throw(e)`, `gen.close()`, and
`yield from`. They resolve through `callbacks::method_for`, which maps a receiver
type plus a name to a def — the same route `xs.sort` takes — because Blaze cannot
attach methods to a built-in type. `send(gen, v)` also exists as a free function;
**`throw` cannot**, since it is a statement keyword, which is why the parser now
accepts a keyword after a `.`.

`gen.throw` and `gen.close` share `resume_with`, which takes a `Resume::Send` or a
`Resume::Throw`. A throw resumes into a *raise* rather than into the body's code:
`VM::throwing` holds the message, and the dispatch loop's first act is to take it
and return `Err`. That reuses the existing unwinding — find a handler, respect
`base_depth`, build the traceback — rather than growing a second copy of it that
would drift. `close()` is `throw(GeneratorExit)` plus the rule that a body which
catches it and yields again is an error.

**A suspended generator's `try` handlers travel with it.** `try_handlers` is a
stack on the VM, so a generator suspended inside a `try` used to leave its entry
on top — where the next error *anywhere in the program* found it and unwound into
a `catch` belonging to a frame that was not running, executing that clause against
the caller's slots. `GenState.handlers` holds them instead, with frame and stack
depths stored **relative** to the generator's base, since a later resume happens at
a different depth.

`yield from` is not sugar for `for v in inner { yield v }`, which is how delegation
used to be spelled: a loop has nowhere to route a sent value through to the inner
generator, and no way to see what it *returned*. It compiles to a loop around
`SendIter` + `Yield`, and `GenState.returned` is where a finished body's return
value is kept so `x = yield from g()` can bind it.

### Builtins that call back into the VM

`sorted(xs, key=f)`, `map`, `filter`, `reduce`, and `min`/`max` with a `key` live in
**[callbacks.rs](john/blaze/src/callbacks.rs)**, separately from the other builtins,
because they need something the ordinary shape cannot give them. A
`Value::NativeFunction` is `fn(Vec<Value>) -> Result<Value, String>` — a flat vector of
values and no handle on the interpreter — so a builtin holding a Blaze function has no
way to *invoke* it. The older workaround for the same wall does not generalise:
`dispatch_dunder` returns a jump target, which works only when the callback's value
is the entire answer.

`print` and `str` are here too, for the same reason — rendering a user class means
running its `__str__`. They used to be `NativeFunction`s that the *compiler*
special-cased, wrapping each argument in a dedicated `Instruction::Str`. That
reached only a value at the top level (never one nested in a list) and only a call
spelled literally (never `map(str, xs)`). Both are gone, and so is the
instruction — which also made printing **11% faster**, since each argument no
longer allocates a `Value::Str` before `print` sees it.

`Value::NativeVm(&'static NativeVmDef, Option<Rc<Value>>)` is the shape that does work.
It receives `&mut VM` and reaches Blaze code through `VM::call_value`; the `Option` is
the receiver when it was reached as a method, mirroring `BoundNative`. The def carries
**parameter names**, which is what makes `key=` and `reverse=` bind — a nameless builtin
still refuses keywords.

Five rules, each of which cost something to learn:

1. **`return Ok(())` inside the dispatch closure does not leave the loop.** Every arm of
   `run_until`'s `match` runs inside a closure, so returning from it means "done with
   this instruction". `Return` and `Halt` need to leave the *loop*, and the depth check
   after the closure is what lets them — both shrink the frame stack to `base_depth`,
   and error unwinding never truncates below it. Getting this wrong is silent: execution
   falls through to the trailing `Push(Nil); Return` the compiler appends to every body,
   so a callback's real value comes back as `nil` with no error anywhere.
2. **The interpreter runs on its own 64 MB stack** (`on_big_stack` in main.rs). Windows
   gives `main` 1 MB and `run_until`'s frame is ~145 KB, so **seven** nested re-entries
   exhausted it and aborted the process — which no `catch` can intercept. `thread.spawn`
   sets the same size, since a Blaze thread runs a whole VM.
3. **`MAX_NATIVE_DEPTH` is the inner guard**, turning runaway nesting into a catchable
   error. Measured with it lifted, the 64 MB stack carries 400–600 levels, so the limit
   of 64 leaves roughly an eightfold margin. The two numbers are coupled: raising the
   limit without raising the stack trades an error for an abort.
4. **Never hold a `RefCell` borrow across `call_value`.** The callback is arbitrary Blaze
   code and may touch the same container, which panics on the second `borrow_mut` rather
   than raising. `sort` snapshots the list and releases the borrow first.
5. **A handler below `base_depth` belongs to the calling run.** Unwinding to it from a
   nested run would truncate frames that run is still executing, so the error propagates
   out through the builtin as an ordinary `Err` instead and the outer loop finds the
   handler itself. `pending_error` is a field, so a thrown value survives the trip.
6. **A value held only in a Rust local is invisible to the collector** — and a callback
   can run a collection. Arguments are popped off the stack before the builtin runs, so
   `sorted([[3], [1]], key=f)` held its list nowhere else; `sort` empties the list for
   the duration; `list(map(f, xs))` accumulates its result in a `Vec`. All three came back
   emptied. `VM::root` keeps a value alive until the end of the current instruction (the
   dispatch loop truncates `native_roots` after each one): `NativeVm` arguments are rooted
   automatically, `iterable_to_vec` roots each item it drains, and `key_all` roots the
   items and keys it sorts by. **A new builtin that holds a container across
   `call_value` must root it.** `tests/cases/gc_roots.bl` covers each route.

`sort` follows CPython exactly on all three of its awkward paths, which is worth keeping:
the list is emptied for the duration, a key function that fails leaves it as it was
found, and mutating it during the sort installs the sorted result and *then* reports
`list modified during sort`.

Omitted arguments arrive as `Nil`, so a body reads them positionally — which means an
explicit `nil` is indistinguishable from an omitted argument. True of every default here
(`key=nil` means "no key"), but check it before adding a parameter where it matters.

`map`, `filter`, `enumerate`, and `zip` are lazy, and derived `IterState` variants are
how: each holds its source as a `Value::Iterator` and pulls one element per step.
`Filtered` is the only one that may pull several. **Each link is a GC root** — a chain
reaches its ultimate source only through them. `map` and `zip` take several iterables,
which needed `NativeVmDef` to grow a variadic parameter: a trailing `*name` collects
the rest, and the fixed parameters ahead of it still bind by keyword. The pack is a
**tuple, not a list** — a list registers itself with the collector on creation, so
packing one per call cost 17% on a print loop. `reduce` is a global because there is
no `functools` to put it in.

### Imports

`Instruction::Import` resolves in order: built-in stdlib module → **embedded
Blaze stdlib module** → `<importing_dir>/<name>.bl` (and package paths relative
to the importing file) → `./<name>.bl` → `./blaze_packages/<name>.bl` →
`./blaze_packages/<name>/<name>.bl` → each entry of the `BLAZE_PATH` env var
(`;`-separated on Windows). A miss names the near-miss if there is one, since the
usual cause is a module under another name (`aio` for `async`, `fs` for `os`,
`regex` for `re`).

A `.bl` module is compiled **once, for the index it will occupy**, spliced onto
the importing VM's instruction vector, and its top level is then **run in that
VM**, in a frame of its own (`<module name>`). Every jump target and function
start the compiler emits is absolute, which is why it is compiled for its
offset; running it in place is what makes every name it creates correct.

It used to run in a throwaway child VM, from a second copy compiled for index 0,
and anything the top level created carried the child's names — so a module
could not call anything from a module *it* imported (that code was spliced into
the child and discarded), and a function stored in a dispatch table or an object
of the module's own class came out wrong.

Four things happen at the splice:

1. **Every name the module owns is rewritten** — what its code stores globally
   (assignments, imports, loop variables, `global x` in a function, compiler
   temporaries), its functions, and its classes, all found statically from the
   compiled code. Loads and stores of them become `LoadModuleGlobal` /
   `StoreModuleGlobal`, which go straight to the module's **namespace dict**.
   Without the rewrite `helper()` inside a module would find an importer global
   called `helper`, and two modules defining `Node` would share a method table.
2. **The namespace dict is the module value**, created before the top level runs
   and filled as it runs. One storage, so a module function updating its own
   counter is seen through `mod.counter` (it used to be a copy taken at import
   time), and `mod.x = 1` from outside is seen by the module's code. Attribute
   assignment is allowed on a module namespace and still refused on an ordinary
   dict, as in Python; `module_namespaces` is how the VM tells them apart.
3. **Functions and classes are registered under `module.name` before it runs.**
   A class also goes into the importer's globals under that name, because
   `find_method` mangles `Class.method` and `new_instance` looks classes up there;
   its `extends` is rewritten to match. `function_params` and `method_kinds` are
   namespaced alongside, or keyword arguments and `@property` stop working across
   a module boundary.
4. **The splice is recorded in `sources`**, so a traceback names each frame's own
   file and quotes its own line. Spans are byte offsets into the module's source,
   and reading them against the main script's quoted whatever sat there.

**A class-position name is resolved to its canonical class**, by
`VM::resolve_class`: a base in `extends`, a type in `catch e (C)`, a class in
`case C(..)`. They are written as *local* names — `from shapes import Shape`
binds `Shape` to the class `shapes.Shape` — and walking the hierarchy by the
written name found no methods, so a subclass of an imported class silently
inherited nothing. The splice rewrites such names inside a module to
`module.name`, and `modules_by_name` resolves that through the module's
namespace. `extends module.Base` is accepted too. A base that names no class is
a `NameError` when the class is first used (`check_bases`); built-in error kinds
are legitimate bases.

Nested imports go through the same VM and the same `module_cache`, so a module
imported from two places runs once. An error in a module's top level keeps its
own message and kind (`catch e (KeyError)` around an `import` works), and the
module frame appears in the traceback.

### The REPL

`run_repl` in main.rs compiles each entry as a **whole program**, for the index
it will occupy, and `VM::run_entry` splices it in — the same mechanism as an
import, minus the namespacing, so a `def` or `class` in one entry is callable
from the next. It used to compile one bare statement at a time and threw away
the compiler's `pending` list, which is why nothing could be defined.

- **An entry continues while a bracket is open, or after a decorator line**
  (`repl_needs_more`). Blaze has no statement terminator, so an unclosed `{` is
  the only reliable signal — which also means a separate `else` line after a
  closed `}` starts a new entry; write `} else {`.
- **A trailing expression is echoed** with `repr`, as Python's REPL does, by
  rewriting it into an assignment to a hidden global that is read and removed
  after the run. A non-nil result is kept as `_`.
- **An error restores the VM**: frames, operands, handlers, the parked error,
  and native roots go back to how they were before the entry, because
  `run_until` propagates an error at a nested `base_depth` without unwinding.

`len(x)` compiles to `Instruction::Len` (it also runs `__len__`), and the
compiler cannot see a module-level `def len` — nor one from an earlier REPL
entry — so the instruction checks at run time that `len` is still the builtin,
and calls whatever the name is bound to otherwise. Before that, a top-level
`def len` was silently ignored by direct calls even in a script.

### f-strings, `format`, and loop targets

**A hole is `expression[!conversion][:spec]`.** `split_hole` in the parser
finds the first `!` (never `!=`) or `:` outside every bracket and string, so
`{d[1:2]}` and `{a != b}` stay whole. `!r` becomes a call to `repr`, and a spec
becomes a call to `format` under the name **`fstring#format`** — a `#` starts
a comment, so no program can spell or shadow it, and a module defining its own
`format` (csv does) cannot capture its own f-strings. The spec is itself parsed
as an f-string, which is what makes `{x:{width}}` work. Only the expression part
is lexed for invalid input: `!` alone is not a token.

[format_spec.rs](john/blaze/src/format_spec.rs) is the mini-language —
fill/align/sign/`#`/`0`/width/grouping/precision/type — as pure functions over a
`Value` and its already-rendered text, with its expected strings checked against
CPython. **Global `format` is Python's `format(value, spec)`** now; it used to be
the free-function form of `str.format`, which nothing called. The method is
unaffected, since methods dispatch straight to their implementation.

**`for a, b in xs` is desugared in the parser** into a loop over a hidden
`for#<offset>` whose body begins `a, b = for#<offset>`, so every later pass sees
only an ordinary loop and an ordinary destructuring assignment. A comprehension
has no body to prepend to, so `Expr::Comprehension` grew an `unpack` field, and
its compiled loop emits the same `Unpack` the assignment does; `variable` holds
the first name so passes that read only `variable` still see a binding.

Targets nest: `ast::Target` is a name or a parenthesised group. A loop's
desugaring gives each group a hidden name of its own (`for#<offset>#<n>`) and
destructures it with one more assignment; a comprehension emits an `Unpack` per
group as its element comes off the stack. `Target::names` flattens a list for
the passes that only need to know what is bound.

`Unpack` drains any iterable through `iterable_to_vec` (`a, b = gen()` works) and
fails as CPython does: `ValueError: too many values to unpack (expected 2)`, and
`TypeError: cannot unpack non-iterable int object`.

**A user error class needs no `init`.** One whose hierarchy reaches a built-in
kind takes the built-in constructor — an optional message, and `kind`/`message`
fields shaped like `ValueError("...")`'s (`seed_error_fields`) — and with no
`__str__` it prints as its message. A traceback's last line names the kind
(`PortError: 70000 is out of range`), as Python's does; it said `Error:` for
everything.

### `lambda`

[lambda.rs](john/blaze/src/lambda.rs) runs at the end of `program_parser`
and turns every `lambda` into a nested `def` with a hidden name
(`lambda#N`), inserted just before the statement holding it; the expression
becomes that name. `Expr::Lambda` therefore never reaches the resolver, the
checker, or the compiler (whose arm is `unreachable!`), and closures, cells,
and `nonlocal` all come from the machinery nested functions already have.
Hoisting changes only *when* the closure value is built, never what it sees,
because closures capture by reference — `[lambda: i for i in xs]` binds late,
as in Python. Positions with no statement around them at run time (parameter
defaults, class fields, decorators) are refused. Hidden names — anything with
a `#` — are filtered out of completions; the formatter spaces a lambda's
colon as `lambda x: x` even inside brackets.

**Generator expressions ride the same pass.** `(e for x in xs if c)` — or bare
as a call's argument, `sum(e for x in xs)` — parses as a comprehension of
`CompKind::Generator`, and `lift_generator` replaces it with a hidden
generator function (`genexp#N`, one parameter for the source) and a call to
it with the iterable. That *is* Python's semantics: lazy, the first iterable
evaluated where it is written (it is the argument), every other name bound
late through the closure, and the loop variable local to the generator. Like
a lambda, it is refused where no statement surrounds it at run time.

`;` is an optional statement separator (`a = 1; b = 2`), accepted after any
statement and never required; the formatter hugs it left, like a comma.

### Performance work

`bench/` holds `.bl`/`.py` pairs and `bench/run.py`, which checks the two
outputs agree before timing either (a speedup that changes the answer is a
bug). It prints two ratios: `total`, the whole process, and `work`, with each
interpreter's start-up subtracted. CPython takes ~15-30 ms to start and Blaze
~2, so on benchmarks this short `total` flatters Blaze; **quote `work`**.

Measuring, when timings cannot be trusted (a loaded machine, and `perf` here
is forbidden by `perf_event_paranoid`):

- [tools/icount.py](john/blaze/tools/icount.py) counts machine instructions
  exactly, by single-stepping under ptrace ([tools/icount.c](john/blaze/tools/icount.c)),
  so load cannot move the number. `ab` compares two builds; `lines` runs a
  program at two sizes and attributes the *difference* to source lines, which
  is an exact profile of the extra work. A million times slower than a real
  run, so give it small inputs. It counts instructions, not cycles -- a
  cache miss is invisible to it -- so confirm a win in time too.
- Time on a busy machine: compare **CPU time** (`os.wait4`'s rusage), not
  wall time, interleaving the two builds, best of N.
- [tools/profile.py](john/blaze/tools/profile.py) is a gdb-driven sampling
  profiler; its `lines` view credits inlined library code to the line of
  Blaze that called it. Samples land on stalled instructions, so a hot
  `write<Value>` is often a wait on something earlier, not the write.

Two measured dead ends, so nobody repeats them: pooling the per-call locals
buffers that frames had before locals moved onto the stack (glibc's per-thread
cache made that malloc nearly free -- moving the locals was what paid), and
boxing `Frame`'s closure fields to shrink it. Neither moved a benchmark.

The rules the speedups rest on:

- **`VM::fast_step` may only shortcut, never define.** It runs the hottest
  instructions (local/global loads and stores, jumps, `+ - * %` and the
  comparisons on two `i64`s, an existing object field, a range `ForIter`)
  before the dispatch closure, and on anything unusual — another type, an
  overflow, a zero divisor, a missing name — returns `false` *before changing
  anything* (`pc` included) so the general arm runs. `tests/cases/fast_paths.bl`
  sits on each of those edges.
- **The fast loop is `VM::run_fast`, a small function of its own.** Inlined in
  `run_until` -- 2,000 lines once the dispatch closure is -- its `pc` and
  countdown were spilled to memory and reloaded on every instruction. It
  returns only for an instruction the general dispatch needs, the end of the
  code, or the periodic checks (every 1024 instructions: collection and the
  sandbox's limits). Each trip out costs a call, so an instruction that is
  common in hot loops belongs in `fast_step` even when its fast path is
  trivial (`Pop`, `Dup`).
- **Fused instructions** (`LocalConstOp`, `LocalConstBranch`, `ForLocal`,
  `LocalProperty`, `CallGlobal`, ...) each stand for a short run of ordinary
  instructions and **replace only the first**. On the operands they expect
  they do the whole run and skip past it; otherwise they are exactly the
  instruction they replaced (`Instruction::unfused`), and the untouched
  originals after them run as written. So no jump target moves, the spans stay
  parallel, and a jump into the middle of a run lands on correct code.
  `compiler::fuse` makes them after the peephole pass. Two traps, both hit:
  an **import rewrites global names** in a module's code, so a fused
  instruction naming a global must be rewritten too (`CallGlobal` is, back to
  `LoadModuleGlobal`) or a module's call reaches the importer's function of the
  same name; and **a `RefCell` borrow held across a fallback** makes the
  fallback's own borrow fail -- `ForLocal` once did that and sent every list
  loop down the slow path, correctly but 20% slower, which no golden test can
  see. Arithmetic goes through `IntOp::apply`, the one definition the fused and
  plain fast paths share.
- **Plain values skip the destructor.** `instructions::overwrite` and
  `discard` drop nil, bools, and numbers by forgetting them, since the
  out-of-line drop of a `Value` is a call and a match on every variant.
- **The dispatch loop holds one `Rc` of the code**, as a slice, and refreshes
  it only when `pc` passes its end. That is sound because code is append-only
  (imports and REPL entries splice onto the end); rewriting an instruction in
  place would break it.
- **Class-derived caches** — `method_cache`, `mro_cache`, `instance_templates`
  — are cleared together by `invalidate_class_caches`, which runs whenever a
  class is bound or rebound, and on every import and REPL entry. A new cache
  keyed by class belongs there.
- **A method is resolved once into a `MethodEntry`** (mangled name, start,
  signature, kind), shared by the method cache, the instance template (for
  `init`), and every `BoundMethod` made from it — so a method call and an
  object construction do no table lookups at all. The entry copies the
  signature and kind out of `function_params`/`method_kinds`, which is why
  those caches must be invalidated whenever either table changes.
- **`FastMap` (FxHash) is for name tables only** — keys from the program's own
  source. A dict built from input keeps SipHash, whose flooding resistance is
  the point there.
- **Field lookup borrows**: `StrKey(name).view()` finds a `Key::Str` without
  allocating, and must hash exactly as `Key`'s own `Hash` does —
  `key_tests::a_borrowed_name_finds_its_field` pins it.

### Parameters and the introspection builtins

**Slots run parameters, then `*args`, then `**kwargs`** (`resolve_function`
declares them in that order and `bind_arguments` fills them so). A keyword no
parameter claims goes into the `**kwargs` dict when there is one, and is an
error otherwise. `*args` is a **tuple** and `dict.items()` yields **tuples**, as
in Python; both were lists, and the CPython-derived generators in
`tests/tools/` had been converting Python's tuples to match — they no longer do.

`isinstance`, `issubclass`, typed `catch`, and `error_lineage_of` share
`vm::class_lineage` (a class's MRO, then the built-in error chain), so the four
cannot disagree about what a class is. `isinstance` accepts a class, a type
builtin (`int`, `str`, ...), a tuple of either, or a type's name as a string —
the last because `type(x)` answers with one. A bool is an `int`, as in Python.
`vars(obj)` returns the object's own field storage, so writes through it show
on the object, as `__dict__` does. `str.join` is a `NativeVm` (`callbacks::JOIN`)
because it takes any iterable, and draining an iterator needs the VM.

The arithmetic of `//`, `%`, and `**` lives in `floor_div_values`, `mod_values`,
and `pow_values`, so `divmod` and `pow` cannot drift from the operators.

**Python spellings pasted code relies on**, each checked against CPython:

- `True`, `False`, `None` lex to the very tokens `true`, `false`, `nil` do, so
  they are literals everywhere (patterns, narrowing) and, as in Python, reserved.
- `str.lower`, `list.append`, `dict.get`: attribute access on a type builtin
  answers the method *unbound* — the free-function form every method already
  has, receiver first — so `sorted(ws, key=str.lower)` works.
- A builtin may declare a trailing `**name` parameter (`NativeVmDef::bind`),
  which collects unclaimed keywords: `dict(a=1, b=2)`.
- `"%s is %d" % (name, n)`: `VM::percent_format` translates each conversion into
  the format-spec mini-language and renders it with the same engine as f-strings.
- Classes: a method named `__init__` is `init`, any `.__init__` attribute reads
  as `.init`, `super()` is `super`, and `class C(Base)` is `class C extends
  Base` (`object` is dropped). An object whose class defines `__call__` is
  callable, both in `CallDynamic` and in `call_value`, so builtins that take a
  function accept one; `sorted`/`min`/`max` order objects by `__lt__`
  (`compare_for_sort`), as Python's do.
- `except T as e`, `except (A, B) as e`, and a bare `except` parse as `catch`
  clauses (an unnamed one binds a hidden name); `raise` lexes to `throw`. Both
  are spellings, not new semantics, and `every_keyword_has_its_spelling`
  checks an alias round-trips through its canonical keyword.
- `json.dumps`/`loads`, `collections.defaultdict`/`deque`; `int()`, `float()`,
  `str()`, `bool()` with no argument; `f"{x=}"`.
- `first, *rest = xs`: `Assignment.star` and `Instruction::UnpackStar`, which
  drains any iterable and pushes head, a list, and tail for the usual reverse
  stores. **A line starting with `*` continues the expression before it** —
  Blaze ignores newlines — so a leading-star target needs a `;` ending the
  statement above it, the same trap as a line starting with `-`.

### `??`, `?.`, `|>`, and `..`

Three operators taken from other languages, each because it fits Blaze's
design rather than for its own sake: `int?` types made nil checks common, and
`?.`/`??` are what make them readable.

- **`a ?? b`** (C#, Swift, Kotlin) is `Operator::Coalesce`, compiled like `or`
  but testing `is nil` instead of falsiness, so `0 ?? 5` is `0`. It sits just
  below `or`, C#'s placement. The checker types it as `a` without nil, joined
  with `b`.
- **`a?.b`** (JavaScript, Swift) short-circuits the *whole* chain:
  `x?.y.z(f())` is nil without evaluating `.y`, `.z`, or `f()`. The parser
  wraps a chain containing `?.` in `Expr::OptionalChain` and marks each
  receiver with `Expr::NilCheck`, carrying a hidden temp (`nil#<offset>#<n>`).
  **It is compiled by rewriting, not by jumping out**, because a call's
  arguments are compiled before its callee: a jump from the middle of a chain
  would leave them on the stack. `take_first_nil_check` replaces the first
  receiver evaluated — the deepest on the spine, descending into an outer
  `NilCheck`'s value for `a?.b?.c` — with a read of its temp, and the rest
  compiles inside a nil test. The resolver collects the temps as locals,
  exactly as it does comprehension variables, and `collect_expr_names` walks
  into both nodes so closure capture sees names inside a chain.
- **`x |> f(y)`** (Elixir) is `f(x, y)`, and `x |> f` is `f(x)`, desugared in
  the parser; nothing downstream knows the operator exists. A stage may be a
  lambda, whose body runs to the end of the pipeline.
- **`a..b` and `a..=b`** (Rust, Kotlin) are `range(a, b)` and `range(a, b + 1)`,
  desugared in the parser between bitwise-or and comparison. They call `range`
  as `parser::RANGE_BUILTIN` (`range#builtin`, registered in `VM::new`), so a
  program that binds its own `range` cannot change what `..` means. The
  formatter hugs both, as those languages write them.

### Garbage collection

`Rc<RefCell<HashMap>>` backs dicts and objects, so reference cycles need breaking. A mark-and-*clear* collector (`gc_collect`) marks everything reachable from the VM's roots, then calls `.clear()` on unreachable containers registered in its isolate's `dicts` and `lists` ([instructions.rs](john/blaze/src/instructions.rs)). Clearing drops the `Rc`s, so the memory is then reclaimed normally.

**The registries belong to an `Isolate`, not to the thread.** An `Isolate` holds
everything one interpreter owns that native code reaches without a VM in hand:
the two registries, the per-class hash rules and pre-hashed keys, the `random`
generator, and the main script's source. Each VM holds an `Rc<Isolate>` and
installs it as the thread's *current* isolate whenever it runs (`run_until` and
construction enter it; `enter_isolate` is free when it is already current), and
`Value::new_list`/`new_dict`/`new_object` register into the current one.

They were thread-local, which made two interpreters in one thread unsafe — the
precondition for embedding. One VM's collector swept the shared registry with
only its own roots and cleared the other's live containers, and the hash rules
(keyed by class name) of whichever was built last applied to both.
`VM::new` adopts the current isolate, so one interpreter per thread — the CLI,
the REPL, `thread.spawn` — is unchanged; `VM::new_isolated` gives a VM a fresh
one. `vm::isolation_tests` builds two interpreters before running either and
checks the heap, hash rules, and RNG; each test fails if the isolate is shared.

Two rules: **a container from one isolate must never be stored in another**
(its collector cannot see the other's roots, so it would be cleared while still
referenced); an embedder exchanges plain host values, never `Value`s. And
**`with_isolate`'s closure must not run Blaze code**, which would re-enter the
thread-local it holds borrowed.

**`VM::for_each_root` is the list of roots, and a missing entry is not a leak — it
clears a container that is still in use.** The symptom is an emptied list or a
missing key, far from the cause; every entry below was once exactly that bug:

- the operand stack, the globals (classes live there, and marking a class marks
  its constant field defaults) -- which holds every running frame's locals,
  including a `finally` block's entry reason, error and all -- and every
  running frame's cells and captures;
- `pending_error`, the module cache, and every function's parameter defaults,
  which are built once and deep-copied into each call;
- `native_roots` — values a builtin holds in Rust across a callback (see the
  sixth rule under "Builtins that call back into the VM");
- *(historical)* modules used to run in a child VM that shared the thread-local
  registries without the importer's roots, and a heavy import cleared the
  importer's data. Modules now run in the importing VM, so there is no second
  root set to forget;
- a `yield` in flight (`yielded`, `suspended`), and every task of a running
  `aio` loop, since a coroutine awaiting a child is held by nothing else.

Reached through `mark` rather than listed: a suspended generator's frame,
operands, and return value; a closure's captured cells; an iterator's source.

All dict/object/list allocation must go through `Value::new_dict` / `Value::new_object` / `Value::new_list` — the registries are the collector's only view of the heap.

**Collection is triggered by allocation, not by step count.** Every 1024 steps the VM compares the registered container count (`VM::heap_size`, dicts plus lists) against `self.next_gc`, and only collects when it is exceeded; the threshold is then reset to twice the surviving count (floor `GC_MIN_THRESHOLD`). Two rules follow:

1. **Never mark by cloning.** Marking walks `&Value` and inserts pointers into a `HashSet`; the set doubles as the cycle guard, so a self-referential list terminates.
2. **Never trigger collection on step count alone.** The original code did both — cloning every root each pass *and* collecting every 1000 steps — which made building an `n`-element list O(n²). A 200k-element list took 88 seconds; it now takes 0.5. There are golden (`tests/cases/gc.bl`) and unit tests covering both the cycle-clearing behaviour and the self-referential-list guard.

### Standard library

The standard library comes in **two kinds**, and which kind a module is follows
from one question: does it touch the outside world?

**Native modules** live in [stdlib.rs](john/blaze/src/stdlib.rs) as a `Value::Dict`
of `Value::NativeFunction`s (or `NativeVm`s, where the VM is needed), built by a
`load_*()` fn and wired up in `load_module`: `sys`, `math` (complete — all 61
CPython names, verified to <1e-13 relative error; `gamma`/`lgamma`/`erf`/`erfc`/
`fsum` are hand-rolled since Rust std lacks them), `fs`, `time`, `random`, `json`,
`net`, `thread`, `crypto`, `regex`, `sqlite`, `ffi`, `process`, `tkinter`, and
`aio` (the event loop, in its own [aio.rs](john/blaze/src/aio.rs), since it needs
the VM).

**Embedded modules are written in Blaze**, in [src/bl/](john/blaze/src/bl/), and
compiled into the binary with `include_str!`: `collections`, `itertools`,
`functools`, `statistics`, `textwrap`, `csv`, `urllib`, `io`, `enum`, `copy`,
`datetime`, `argparse`, `logging`, `bisect`, `heapq`, `operator`, `string`,
`fractions`, `shlex`, `pprint`, and `unittest`. None of them touches the OS, and
expressing them in Blaze costs about a fifth of the Rust and makes the language
exercise itself — `collections` is where classes and the dunder protocol get
used the way a user would, `itertools` where generators do, and `fractions`
where arbitrary-precision integers earn their keep (a denominator can grow
without bound, so `Fraction(1, 3) * 3` is exactly 1).

Three of the newer ones are worth a note:

- **`operator.attrgetter` and `methodcaller` are written on `getattr`**, so a
  `@property` runs and a method comes back bound, as `obj.name` would. They
  were absent until `getattr` existed, rather than offered as an `itemgetter`
  that would have missed properties and methods.
- **`unittest` registers tests by passing the function**, not by naming methods
  `test_*`. There is no reflection, so a `TestCase` cannot enumerate its own
  methods.
- **`fractions.from_float` is a continued-fraction expansion**, not a
  Stern-Brocot walk. The walk approaches from one side and, stopped by a
  denominator limit, returns whatever it had reached — `33/100` for `0.333333`
  where the answer is `1/3`. Each continued-fraction term jumps a whole run of
  those steps, and its convergents are the best approximations for their
  denominator.

They load through **exactly the same path a user's `.bl` module does**
(`VM::build_module`), so there is no second module system to keep in step.
`stdlib::embedded_source` is consulted *before* the working directory, so a stray
`csv.bl` beside a script cannot silently replace the real one. `NATIVE_MODULES`
and `EMBEDDED_MODULES` are the published lists, and `module_listing_tests` checks
each name against the loader that answers for it — including that no module is
both, since `load_module` runs first and the Blaze copy would be dead code.

Two consequences worth knowing:

1. **A bug in the interpreter is a bug in the standard library.** Writing these
   found four language gaps in an afternoon — list concatenation, sequence
   repetition, `ord`/`chr`, and no way to call a function with a computed
   argument list. All four are now filled; see below.
2. **`blaze fmt --check src` covers them**, and `token_stream_is_preserved` runs
   over them like any other `.bl` file. A stdlib module that will not format is a
   formatter bug worth knowing about.

Three notes on the native ones that were filled in:

- `fs` gathers what Python spreads across `os`, `os.path`, `shutil`, and `pathlib`, because Blaze has no submodules. `read_dir` and `walk` sort their results — a directory's order is filesystem-dependent, and a script whose output changes between machines is not reproducible. The path functions (`join`, `basename`, `dirname`, `extension`, `stem`, `absolute`) never touch the disk, so they work on paths that do not exist.
- `time` is UTC only and has no `strftime`. `time.utc(ts)` returns a dict of fields and `time.iso(ts)` gives ISO 8601; both use Hinnant's civil-date algorithm and are verified against CPython's `datetime` at 15 timestamps including pre-epoch, leap days, and year boundaries. Pre-epoch stamps are negative, so the time of day needs `div_euclid`/`rem_euclid` — plain `%` yields a negative hour.
- `random` draws everything from the isolate's `StdRng`, so `random.seed(n)` makes a whole run reproducible. That is what lets `tests/cases/time_random.bl` be a golden case at all. Note rand 0.10 renamed the convenience trait to `RngExt`, and it must be imported at *module* scope — a `use` inside `load_random` does not reach the items `entry!` expands into.

The **methods on the primitive types** are separate, in [builtins.rs](john/blaze/src/builtins.rs), and are likewise complete against CPython: all 47 of `str`'s, and all 11 each on `list` and `dict`. The module doc lists the handful of deliberate divergences (`maketrans` maps strings not ordinals, `format` is positional-only).

The **cross-type builtins** are split by whether they need the VM. `len`, `sum`, `abs`,
the conversions are plain `NativeFunction`s registered in `VM::new`; `sorted`, `min`,
`max`, `map`, `filter`, `reduce`, `any`, `all`, `enumerate`, `zip`, `iter`, `next`,
`send`, `print`, and `str` are `NativeVm` defs in
[callbacks.rs](john/blaze/src/callbacks.rs) — the first three take a `key`, the next
group takes a function outright, and the last two need the VM to run a `__str__`.

Both were verified the same way, and it is the way to verify the next one: generate a corpus, run it under CPython, and diff. `tests/cases/methods_str.out` and `methods_collections.out` **are CPython's output**, not merely what Blaze printed — so `BLESS=1` on those two is only ever correct if the generator was re-run too.

`sys.read_line`, `sys.read_bytes(n)`, `sys.write`, and `sys.flush` are raw stdio,
for programs that speak a protocol — a language server's message is a
`Content-Length:` header and then exactly that many bytes, with no newline to
stop at, which `input()` (it reads a line and trims it) cannot read. They share
Rust's process-wide handles, so mixing a line read and a byte read is consistent.

`sys.argv` comes from `stdlib::SCRIPT_ARGS`, a `OnceLock` that `main` fills with everything from the script path onward — so `blaze run x.bl --flag` gives the script `["x.bl", "--flag"]`. It must be set before the VM starts, and both the `run` subcommand and the bare `blaze x.bl` shorthand set it.

Resources that can't be represented as a `Value` (files, sockets, sqlite connections, loaded libraries, GUI widgets) are kept in **thread-local `RefCell<HashMap<i64, T>>` tables with an incrementing counter, and Blaze code holds an opaque `Value::Int` handle**. This pattern recurs in `files.rs` (`OPEN`, behind a file object's hidden `#handle` field), `stdlib.rs` (`SOCKETS`, `SQLITE_DBS`, `WINDOWS`/`BUTTONS`/`LABELS`/`TEXT_INPUTS`), and `ffi.rs` (`LIBRARIES`).

Because the tables are thread-*local*, `thread.spawn` cannot share them: it
re-lexes and re-compiles the main source (read from the spawning isolate before the thread starts) from scratch in the new thread and runs the
named function in a fresh VM. Three things follow, and each was a bug:

- **The spawned function gets no module globals**, because the top-level
  statements are deliberately skipped — re-running them would repeat every side
  effect the program has already had, once per thread. So `thread.spawn` takes an
  **argument list**, which is the only way to hand a thread anything.
- **Those arguments travel as JSON**, as do queued values, because a `Value`
  holds `Rc`s and is not `Send`. The receiver gets a *copy*; a value JSON cannot
  express is refused at the boundary rather than arriving as something else.
- **The callee is entered through `call_value`.** Pushing a bare `Frame` left
  `slots` empty, so any spawned function with a local died on `Local slot 0 out
  of range`.

`thread.join`/`join_all`, `lock`/`acquire`/`release`, and `queue`/`put`/`get` are
backed by **process-global** `LazyLock<Mutex<..>>` tables rather than thread-local
ones — the whole point of a lock is that another thread can reach it.

[ffi.rs](john/blaze/src/ffi.rs) dispatches by `std::mem::transmute`ing the symbol to a fixed `fn(usize, usize, usize, usize)` (or all-`f64`) signature, padding missing args with zeros. Supported arg/return types are exactly `"int"`, `"float"`, `"string"`; mixing int and float args in one call is not expressible.

### Adding things

- **A new instruction**: `enum Instruction` in [instructions.rs](john/blaze/src/instructions.rs) → emit it in `compiler.rs` (with a matching `spans.push`) → handle it in the `vm.rs` dispatch `match` → if it carries a jump target, add it to `optimize_bytecode`'s rewrite arm → optionally mirror in `codegen.rs`.
- **A new stdlib function**: add a `dict.insert(name, Value::NativeFunction(|args| ...))` inside the relevant `load_*()`. Remember the quote convention on strings.
- **A builtin that takes a function, or keyword arguments**: add a `static NativeVmDef`
  to [callbacks.rs](john/blaze/src/callbacks.rs) with its parameter names, list it in
  `install`, and — if it is also a method — in `method_for`. Call the callback with
  `vm.call_value(f, args)`, holding no `RefCell` borrow while you do. A plain
  `NativeFunction` can do neither.
- **A newly iterable type**: one arm in `sequence_items`, which every builtin consults;
  add the matching arm to `VM::make_iterator` if it has no positional access.
- **New syntax**: token in `lexer.rs` → combinator in `parser.rs` (mind the `.or(...)` ordering in the final `import_stmt.or(try_catch_block).or(assignment).or(...)` chain — `assignment` must precede `set_assignment` and `expr_stmt`) → AST node → compile → execute. **Then teach [fmt.rs](john/blaze/src/fmt.rs) how to space it**: a new token defaults to a space on both sides, which is right for an operator and wrong for a delimiter or a prefix. `ends_value` also needs the arm if the token can end one, or a following `(` will not read as a call.

## Known rough edges

Treat these as pre-existing, not as things you broke:

- The typechecker reports, never blocks: every finding is a warning, so a gap in inference cannot break a working script. It knows class shapes, field types, unions, and optionals, and narrows on `!= nil` and `type(x) == "..."`. It has **no generics**, so a container's element type comes from its literal or its annotation and never from a call; and narrowing sees only the conditions listed above — a helper like `is_present(x)` proves nothing.
- **`f(*xs)` and `f(**d)` both spread**, into any call including constructors and
  methods, and may be mixed with ordinary and keyword arguments. A `**d` must be
  written last, since it contributes to the keyword set whatever follows it.
  `apply(f, args)` in [callbacks.rs](john/blaze/src/callbacks.rs) predates the
  syntax and still works — it is what `functools.partial` and
  `itertools.starmap` are written against.
- `@property`, `@<name>.setter`, `@staticmethod`, and `@classmethod` work on methods;
  a *wrapping* decorator is a hard error there (see above). Decorators on plain and
  nested functions work as before. You cannot add a method to an existing type. Multiple inheritance works via a C3 MRO (`VM::mro`); a cyclic or inconsistent `extends` degrades to a best-effort order instead of erroring as CPython does. `__str__` **nests**: `print([obj])` runs it, because `format_value` takes a callback for objects (`format_with`) and the VM supplies one that re-enters. `__repr__` is preferred when nested and `__str__` at the top level, each falling back to the other — CPython's nested fallback is the default `<object ...>`, but with one dunder for both positions, falling back is the more useful rule.
- A bare function name loads as `Value::Function(name)` — its own type, so `type(f)`
  is `"function"`, a string is not callable however its text reads, and a
  function is hashable via `Key::Func` (a *different* key from the string of its
  name; `key_tests` enforces that they cannot collide). Closures work — a nested `def` capturing an enclosing local becomes `Value::Closure`, with shared `Rc<RefCell<Value>>` cells so `nonlocal` mutation is visible to siblings.
- Keyword arguments work for Blaze-defined functions, methods, and constructors, and
  for the `NativeVm` builtins in [callbacks.rs](john/blaze/src/callbacks.rs) — but not
  for a plain `NativeFunction`, which is a bare `fn(Vec<Value>)` with no parameter
  names to match against. `bind_arguments` binds names to slots for Blaze functions;
  `NativeVmDef::bind` does the same job for the builtins that carry names.
- `for` compiles to `GetIter` + `ForIter`, a real iterator protocol. A user class
  supplies `__iter__`/`__next__` (ending with `throw StopIteration`) or the older
  `__len__`/`__getitem__` pair, which still works. `Value::Range` stays lazy —
  stepping one is O(1) arithmetic, so `for i in range(10_000_000)` peaks at 9 MB.
  **`sequence_items` is the no-VM definition of "iterable"** (lists, tuples, sets,
  ranges, strings as characters, dicts as keys) and `VM::iterable_to_vec` is the
  full one, which also drains an iterator or a user object. Builtins needing every
  element must use the latter, or `sorted(iter(xs))` reports "not iterable".
- Generators are complete: `yield` (an expression, so `send` works), `yield from`,
  `gen.send`/`gen.throw`/`gen.close`, lazy and infinite sequences, generator methods
  and closures.
- Coroutines are the same machinery with a different driver: `async def` builds a
  `Value::Coroutine` over the same `GenState`, and the `aio` loop resumes it.
  `await` outside an `async def` and `yield` inside one are hard errors, so the two
  cannot be confused; there are no async generators, `async for`, or `async with`.
- `map`/`filter`/`enumerate`/`zip` are **lazy**, as CPython's are — each is an
  `IterState` pulling one element from its source, so they chain and they terminate
  over an infinite generator. They were lists until generators arrived, at which
  point eagerness became a real defect rather than a simplification. Cost: +12% on
  `sum(map(f, range(300k)))`, which is the price of laziness working at all.
  Two consequences: `print(map(...))` shows `<iterator>`, and a lazy iterator
  raises when *consumed*, not when built.
- `with expr as name { }` runs `__enter__`/`__exit__`, and closes a file object, whose class has no Blaze methods to dispatch to. It compiles to the same `SetupTry`/`EndFinally` shape as `try`/`finally`, with `NO_CATCH`.
- `Instruction::Call` is an `unreachable!()` variant — `CallDynamic` does all the work. (`MakeTuple` and `MakeSet` are *not* dead any more; tuple and set literals emit them.)
- `blaze compile` writes C but never invokes a C compiler. It covers only a subset of the language — but that subset is now enforced, and verified against the interpreter by a differential test, rather than silently miscompiled. Every construct added since (`match`, `await`, a bignum literal) is named in its rejection list; the C runtime's `Value` holds an `int64_t`, so an arbitrary-precision literal has nowhere to go.
- Sets and dicts have no positional access, so `make_iterator` flattens them to a
  list *once* — a dict to its keys, in insertion order. Doing it per step would make iterating an
  n-element container O(n²). **`for k in d` and `sorted(d)` must agree**, and before
  both were taught about dicts, iterating one raised `Key not found: 0`.
- Collection helpers exist in both spellings — `append(xs, v)` and `xs.append(v)` are the same function (see `builtins::install`).

Recently fixed — do not "re-fix" or re-document these as broken:

- **`elif` exists**, as a keyword meaning exactly `else if` (`else_tail` in the
  parser nests it as an `else` holding one `if`). Before it did, `} elif c { }`
  *parsed* — as the variable `elif`, the expression `c`, and a set literal — because
  statements need no separator. That class of typo is still possible for other
  words; `lsp/GAPS.md` tracks the undefined-name check that would catch it.
- JSON `null` and SQL `NULL` are `nil`. Both were the integer `0`.
- A class equals itself: `Value::Class` compares by name, which is unique in a VM.

- `DEBUG: STORE/LOAD` `println!`s in the VM are gone.
- `a, b = 1, 2` binds every target and swaps correctly. `a, b = xs` destructures a sequence via `Instruction::Unpack`; its arity is checked at *runtime*, since a sequence's length is not known at compile time. Any other arity mismatch is still a parse error.
- Indexing is bounds-checked via `resolve_index`, supports negative indices, and raises a catchable error instead of panicking.
- The CLI propagates failure into a non-zero exit code; parse errors print `file:line:col` with a source line via `report_parse_errors`.
- Constructors run: `Instantiate(class, argc)` pops its args, calls `init` through `find_method` (walking `extends`), and uses `Frame::discard_return` so the object rather than `init`'s return value is the result.
- Arithmetic and comparison promote int→float via `numeric_pair`/`numeric_binop`; integer arithmetic promotes to arbitrary precision rather than overflowing; `//` and `%` follow Python's sign rules; strings compare lexicographically.
- `and`/`or` short-circuit via `Dup` + `JumpIfFalse`/`JumpIfTrue` emitted by the compiler; the `And`/`Or` instructions are now dead.
- Imports are memoized per VM by canonical path, and cycles are reported instead of recursing forever.
- `print` renders collection contents; floats always show a decimal point via `format_float`.
- Unary minus, `+=`/`-=`/`*=`/`/=`/`//=`/`%=`/`**=`, `break`/`continue`, and `in`/`not in` all exist.
- `break`/`continue` are compiled through `LoopCtx` in [compiler.rs](john/blaze/src/compiler.rs): each emits a placeholder `Jump(0)` that the enclosing loop patches. **A `for` loop must patch `continue` to the increment, not the condition** — patching it to the loop head skips the counter bump and hangs.
### Typed `catch` and the error hierarchy

`catch e (TypeError) { }` catches one kind; several clauses may follow one
another, and `catch e { }` — no types — still catches everything, which is what
keeps every existing program working.

**The types are read as plain names, not expressions.** Every useful one is a
name, and it keeps a clause resolvable without evaluating anything on the error
path.

`ERROR_PARENTS` in vm.rs is the hierarchy: a static table of kind → parent,
every chain ending at `Error`. **A table rather than real `Value::Class`
entries**, because a VM-raised error is `Object("Error", { kind, message })` and
its *kind* is its type — a class per kind would change that shape, and with it
everything that already reads `e.kind`. `LookupError` covers `IndexError` and
`KeyError`; `ArithmeticError` covers `ZeroDivisionError` and `OverflowError`.

`error_lineage_of` joins two sources, and the order is what makes them compose: a
user class contributes its **MRO**, so `class Timeout extends IOError` is caught
by `catch e (IOError)`; a built-in kind contributes its chain from the table.
Walking the result finds either.

Compilation is a jump chain at the single existing catch target, so `SetupTry`
is unchanged. The error is parked in a temporary — each clause has to test it
*without* consuming it, since a clause that does not match must leave it for the
next one. `Instruction::MatchError(names)` pops it, pushes a bool, and is
**non-raising by construction**: a value that is not an error matches nothing
rather than failing.

Four rules:

1. **An error no clause matches is re-thrown**, not swallowed. The compiler
   emits the re-throw at the end of the chain, and only when every clause is
   typed. Without it, adding a type to a `catch` would silently start
   discarding everything else — the one failure a typed catch could introduce.
2. **The finally-only handler is still installed during the chain**, so cleanup
   runs on the re-throw exactly as it does on a `return` from inside a clause.
3. **A thrown string has no type.** `throw "text"` is not an error object, so
   only a bare `catch` takes one. Stated rather than guessed at: making strings
   match `Error` would mean a typed clause silently swallowing them.
4. **A clause after a catch-all is a parse error.** It could never run, and dead
   code that reads as though it handles something is worse than a diagnostic.

The built-in kinds are also **constructors**: `throw ValueError("bad input")`
builds exactly what the VM raises internally, so a thrown error and a raised one
are indistinguishable to both `catch e (ValueError)` and `e.kind`. The message
defaults to the type's own name. `StopIteration` stays a bare *value* rather
than a constructor, because `throw StopIteration` — no call — is how every
existing iterator ends.

- **Leaving a `try` other than by falling out of the bottom** works for all four
  routes — `return`, `break`, `continue`, and a second `throw` — and each of them
  was broken in a different way. Three rules hold it together;
  `tests/cases/try_control_flow.bl` (CPython-derived) and
  `tests/cases/finally_nesting.bl` pin every case:
  1. **A handler is only live while the block that installed it is.** `ClearTry`
     covers the fallthrough; `perform_return` drops what the frame still owned;
     and `Loops::handlers_to_clear` counts the blocks a `break` is jumping out of
     so the compiler can emit one `ExitTry` each. A leaked handler is not a leak
     in the usual sense — the *next* `throw` anywhere in the program unwinds into
     a `catch` whose frame is not running, and executes it against whatever frame
     is. That surfaced as wrong answers, repeated output, and
     `Local slot 0 out of range` blamed on an unrelated function.
  2. **Reaching a `catch` does not discharge the `finally`.** The VM pushes a
     finally-only handler (`NO_CATCH`) back before jumping to the clause, so a
     `return`/`break`/`throw` from inside it still cleans up; the compiler emits
     the matching `ClearTry` for the fallthrough path. Before this, the `finally`
     ran *only* when the clause fell out of its own bottom.
  3. **Why a `finally` was entered belongs to that `try` statement.** Every route
     into the block leaves a reason on the stack — `Nil` for the fallthrough,
     pushed by the compiler; a `finally_reason` marker carrying the error, the
     return value, or the resume address, pushed by the VM — and the block's
     first instruction parks it in a compiler temporary of *that* statement.
     `EndFinally` reads it back and carries on. This used to be one VM-wide
     `unwinding` slot plus per-frame `pending_return`/`pending_jump`, so any
     try/finally run inside a `finally` — directly, or in a function it called —
     overwrote the outer one: an error in flight was silently dropped, and a
     `break` or `continue` out of a `finally` left its error behind for the next,
     unrelated `finally` to re-raise. A temporary belongs to one statement in one
     frame activation, so none of that can happen, it travels with a suspended
     generator's frame, and the collector sees it as an ordinary slot.

     `perform_return` walks past catch-only handlers to the innermost one with a
     `finally`; it used to stop at the first, so a `return` inside
     `try { .. } catch` inside `try { .. } finally` skipped the cleanup.

  `Instruction::ExitTry` is what `break`/`continue` emit instead of `ClearTry`. It
  pops the handler *and* runs the `finally`, resuming at the following
  instruction — which is the next `ExitTry` or the jump itself, so nested blocks
  chain inner-first with no target for the compiler to patch.
- Negative indices work on lists, tuples, and strings, all via `resolve_index`.
- Tuple literals (`(1, 2)`, `(5,)`, `()`) emit the formerly-dead `MakeTuple`; `(a)` stays plain grouping, distinguished by the trailing comma.
- Ternary `a if c else b` sits at the lowest expression precedence. Statements starting with `if` are matched by `if_block` earlier in the chain, so there is no ambiguity.
- Parameter defaults are `const_value`-evaluated at compile time into `FunctionSignature.defaults`, then `deep_copy`'d per call by `bind_arguments` — which is the single place all three call sites (function, method, constructor) bind arguments.
- Compound assignment is its own AST node, not parser sugar. The compiler uses `Dup`/`Dup2` so `f()[k()] += 1` evaluates `f()` and `k()` exactly once.
- f-strings lex to `FStringVal` and are expanded by `build_interpolation`, which re-lexes each `{...}` hole and parses it with the standalone `expression_parser()`. That extraction exists *because* of f-strings — `expression_parser` does not depend on `statement_parser`.
- Method syntax on builtins (`xs.append(1)`, `s.upper()`) resolves in three stages in `GetProperty`. `callbacks::method_for` goes first, so `xs.sort(key=f)` finds the re-entrant version rather than a nameless one that would reject the keyword. **[builtins.rs](john/blaze/src/builtins.rs)** owns every method of `str`, `list`, and `dict` and `builtins::method_for` maps a receiver type plus a name **straight to a fn pointer**, consulted first. Only the cross-type helpers (`len`, `sorted`, `sum`/`min`/`max`, the conversions) fall through to `vm::builtin_method_for`, which still looks the name up among the globals. Either way the result is wrapped as `Value::BoundNative` and `CallDynamic` prepends the receiver, so `xs.append(1)` and `append(xs, 1)` execute identical code — `builtins::install` registers each implementation as a free function too. Dict keys deliberately win over methods.

  **A user's `def` beats a builtin of the same name.** `VM::new` drops any builtin
  global that a top-level user function shadows, because `LoadGlobal` consults
  `globals` before the function table. Without it a script defining `add` got the
  *set* `add` — which is exactly how this was found, in `tests/cases/closures.bl`.
  A module-level *assignment* still wins over both, since it just writes to
  `globals`.

  **Do not move the type methods back onto global lookup.** The names now include `count`, `index`, `copy`, and `format`; when dispatch went through the globals, `count = 0` in user code broke every `xs.count(...)` in the program.
- `Value::Class` carries a fourth field: constant class-level initializers. `Instantiate` seeds each object with `inherited_fields` (base-first) then the class's own, all `deep_copy`'d so instances never share a mutable field. `typechecker::check_class_fields` rejects non-constant initializers — one of the few things the typechecker actually enforces.
- `global x` compiles to `DeclareGlobal`, which adds the name to `Frame::global_names`; `Store` then redirects to `frames[0]`. Frames at global scope skip the check entirely.

### Parser construction can overflow the stack

The precedence ladder is `.boxed()` at every level. This is not cosmetic: chumsky 0.9
combinators deep-clone, and without boxing the cloned tree grew large enough that
*building* the parser overflowed the stack — every program crashed, including
`print(1)`. If you add a level or another `.clone()` of a ladder rung, keep it boxed.

## Distribution (Windows)

- `src/bin/blazew.rs` is a second binary with `#![windows_subsystem = "windows"]` whose whole job is to re-exec `blaze.exe idle` with `CREATE_NO_WINDOW`, so the GUI launches without a console. It forwards its own arguments, so "open with" on a `.bl` reaches the editor.
- `installer/build_installer.ps1` copies `target/release/{blaze,blazew}.exe` + `blaze.ico` next to itself, writes `installer.sed`, and drives `iexpress.exe` to produce `Blaze_Installer.exe`. Run it from `john/blaze/installer/`.
- `installer/install.ps1` installs to `%LOCALAPPDATA%\Blaze`, appends to the user `PATH`, creates a Start Menu shortcut to `blazew.exe`, and registers the `.bl` file association under `HKCU:\Software\Classes`.

## IDLE, the editor

[idle.rs](john/blaze/src/idle.rs) is `blaze idle [file]`. It embeds no VM — running
a script shells out to `current_exe() run <file>` — but it does share the front
half of the pipeline, and that is the point: **colouring runs the real lexer and
Format Document runs the real formatter**, so neither can drift from the language.
A keyword added to `lexer.rs` is highlighted the same day.

Four things about it are not obvious:

1. **A rich edit control counts a line break as one character.** `WM_GETTEXT`
   returns `\r\n`, but every selection offset is measured against an internal
   buffer holding a single `\r`. Every routine here normalizes to `\n` first and
   works in those coordinates; mixing the two colours the wrong text, drifting
   further out of place with each line. `utf16_map` handles the other half of the
   same problem — offsets are UTF-16 units, so an emoji shifts everything after
   it. Both have unit tests.
2. **Comments are found, not lexed.** `logos::skip`s them, so no token span can
   ever cover one. `color_spans` marks the bytes every token claimed and treats
   any unclaimed `#` as a comment to end of line — which is also what keeps the
   `#` inside a string uncoloured.
3. **Typing repaints one line; a paste repaints everything.** Outside a
   triple-quoted string no token spans a newline (`#` stops at one), so a
   keystroke only invalidates its own line. The buffer's length delta decides:
   more than two characters is a paste or a block delete, and repaints the
   file. A file containing `"""` or `'''` repaints whole on every keystroke,
   since opening or closing one recolours every line after it.
4. **A run happens on a worker thread**, posting back through an `nwg::Notice`
   with its `Child` parked in a mutex so *Stop* can kill it. It used to call
   `Command::output()` on the UI thread, so a script with an infinite loop froze
   the editor with no way out. Both pipes are drained by their own threads,
   because a script that fills the 64 KB pipe buffer would otherwise block on its
   own `print`.

`color_spans`, `utf16_map`, and the offset conversions are pure functions with
tests; everything else needs a window and is not covered.

`winapi` is a direct dependency (Windows only) for the four things nwg does not
wrap: `WM_SETREDRAW` around a repaint, `EM_REPLACESEL` for auto-indent,
`GetKeyState` for the shortcut modifiers, and `GetTextFaceW` to find out whether
GDI really gave us the font we asked for — a missing family is substituted
silently, so "Cascadia Mono" would otherwise fall back to something proportional
without saying so.

## The language server

[lsp/server.bl](john/blaze/lsp/server.bl) is an LSP server **written in Blaze**. It is
`include_str!`ed into the binary and run by **`blaze lsp`**, which is what an editor
starts — so it is one file with no imports of its own, since an embedded script has no
directory to import a sibling from. `blaze run lsp/server.bl` runs the same file from
source while working on it, and `tests/lsp.rs` checks the two answer alike. It is
and it is also the project's main dogfooding exercise: a long-running, multi-module
program speaking a real protocol. [lsp/GAPS.md](john/blaze/lsp/GAPS.md) is the log of
every language gap it has found and what was done about each; **its Open list is the
roadmap**, so add to it rather than working around a gap in the server.

It publishes diagnostics, answers for the document outline (`lang.symbols`,
built on the `span` every `FunctionDef` and `ClassDef` carries), and for
go-to-definition (`lang.definition`, which lexes the name under the cursor and
resolves it by the language's scoping — innermost function out, honouring
`global` — without needing spans on expressions; through an import it follows
into the module's file, found by `vm::find_module_file`, the one list of candidate
paths the VM itself uses), and for references and rename
(`lang.references`/`lang.rename`: the uses are the name tokens that resolve to the
same definition). `name_tokens` is where the lexing subtleties live — it reaches
into f-string holes and marks attributes and keyword arguments, which look like
uses of a variable and are not. **Rename refuses rather than risk a changed
meaning**: a name already used in the file, a builtin, or a name some call passes
by keyword. And for autocomplete (`lang.completions`), offering in-scope variables,
parameters, module globals, builtins, and keywords, or module and class members
after `.`.
Diagnostics come from the built-in `lang` module
([lang.rs](john/blaze/src/lang.rs)), whose `lang.check(source)` runs exactly what
`blaze run` runs before executing — invalid input, then the parser, then the checker —
and returns positions already in the protocol's shape: 0-based lines, and characters
counted in **UTF-16 code units**, which is what VS Code counts. A byte or `char` offset
would drift on the first non-ASCII character.

[tests/lsp.rs](john/blaze/tests/lsp.rs) drives the server over real pipes and parses
its output frame by frame, so a `Content-Length` that counted characters instead of
bytes fails there exactly as it would in an editor.

## VS Code extension

`vscode-blaze/` is the single VS Code extension (a near-duplicate
`vscode-extension/` was merged into it and deleted). It is unpublished. Besides the
TextMate grammar and snippets it is the language server's client, and it has **no
npm dependencies**: `client.js` is a small hand-written LSP client (JSON-RPC framing
over the child's stdio), `convert.js` maps protocol values to VS Code types, and
`extension.js` is only wiring. That split is what makes it testable without VS Code:
`test/client.test.js` drives the client against the real `blaze lsp`, and
`test/extension.test.js` activates `extension.js` against a stand-in `vscode` module
that records what it registers. Every test cleans up its server in an `afterEach`,
and `tests/vscode_client.rs` has a hard deadline — a failed assertion once left a
server running and hung the run instead of failing it. Note the
language configuration deliberately declares **no** `blockComment` — Blaze only has
`#` line comments, so offering `/* */` would emit code that fails to lex.
