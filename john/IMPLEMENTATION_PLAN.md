# Blaze — Implementation Plan

Blaze is an early-alpha scripting language. The goal is a credible, usable language with
Python's ergonomics, Rust's type discipline, and C's compilation model.

This plan is **foundations first**: each stage unblocks the next. Resist reordering it —
several attractive items (JIT, LSP, package registry) depend on work that has not
happened yet, and doing them early wastes the effort.

## Guiding decisions

- **No breaking changes are required.** Method syntax (`xs.append(1)`) and free-function
  syntax (`append(xs, 1)`) resolve to the *same* implementation, so there is nothing to
  deduplicate. Both stay.
- **The typechecker is the differentiator**, and it is the least-built part of the
  project. It is Stage 3, not Stage 1, because it needs name resolution first.
- **Don't rewrite the VM.** Its problems are specific and fixable. A rewrite would throw
  away working imports, tracebacks, exception handling, and the GC fix.

## Current state

Working: full expression/statement grammar; classes with fields, multiple inheritance
and a C3 MRO, and the operator dunders; closures with `nonlocal`; functions with
varargs, defaults, and keyword arguments; lists/dicts/tuples/sets with reference
semantics; dict keys of any hashable type; hashed sets with the full CPython
surface; slicing; comprehensions; f-strings; chained
comparison; `try`/`catch`/`finally` and `with`; decorators on functions; modules with
caching and cycle detection; 13 stdlib modules, of which `math` is complete against
CPython, as are the `str`/`list`/`dict`/`set` methods; a gradual typechecker that warns;
cross-platform (Windows/Linux/macOS).

Tests: 98 unit, 29 golden cases, 2 C-backend (one of which compiles the emitted C with
a real compiler and diffs it against the interpreter), 6 host-OS scripts. Four golden
cases hold **CPython's** output rather than Blaze's. CI for three OSes exists and
**has never run** — see the blocker below.

Performance: **3–4× slower than CPython** on `fib(25)`, a 1M-iteration loop, and a 200k
list build. Startup is faster than CPython (~50 ms vs ~73 ms).

---

## Stage 0 — Make the work visible

- [x] Commit the repository. It had zero commits.
- [ ] Add a git remote and push, so CI runs for the first time. Still the only thing
      that covers **macOS**, and the only continuous check.
- [x] Verify Linux for real. Done from Windows with no root, via WSL plus Zig as the C
      toolchain — see the portability section of CLAUDE.md for the exact recipe. Both
      the `--no-default-features` and the full build (bundled SQLite, `ring`'s TLS
      assembly) compile, and all 106 tests pass, including the four golden cases whose
      expectations come from CPython.

      It immediately found two bugs invisible from Windows: an import that had become
      Windows-only (`Rc` in `stdlib.rs`), and `blaze run x.bl | head` panicking because
      Rust's runtime ignores `SIGPIPE`. That is the argument for doing this continuously
      rather than once.

## Stage 1 — The resolver (the keystone) — **done**

- [x] **`resolver.rs`** — assigns each function a local slot table. A name assigned
      anywhere in a body is local unless declared `global`.
- [x] **`compiler.rs`** — `Scope` selects `LoadLocal`/`StoreLocal` for locals and
      `LoadGlobal`/`StoreGlobal` for module level. Compiler temporaries take unnamed
      slots inside functions, so they cannot collide with user names.
- [x] **`vm.rs`** — `Frame::slots: Vec<Value>`; globals moved to `VM::globals`.

Measured effect (best of 3, release build):

| Benchmark | Before | After |
| --- | --- | --- |
| `fib(25)` — function-heavy | 264 ms | **181 ms** (−31%) |
| 200k list build + iterate | 394 ms | 318 ms (−19%) |
| 1M loop — entirely module-level | 613 ms | 490 ms (−20%) |

Function-heavy code gains most, as expected: module-level code deliberately still uses
the name-keyed global map.

**Do not attempt a JIT yet.** Blaze is now ~2.5× CPython on `fib(25)`. Re-benchmark
before considering one.

Closures are now *implementable* but not implemented — that is Stage 2.

## Stage 2 — Semantics that depend on the resolver

- [x] **Closures / upvalues.** Nested `def`, captured environments, and first-class
      function values. Captures are shared cells, so mutation is visible both ways;
      `nonlocal` rebinds an enclosing variable instead of shadowing it. This makes
      `map`/`filter`/`reduce`/`compose` writable in Blaze itself.
- **Iterator protocol.** Partly addressed: `range` is now a lazy `Value::Range` with
  O(1) length and indexing, so `for i in range(10_000_000)` went from **1674 MB to
  8.9 MB** peak working set. The general protocol is still open — `for` remains an
  index loop, so a user class needs `__len__`/`__getitem__` rather than `__iter__`,
  and generators (`yield`) need suspendable frames, which is a separate project.
- [x] **Exception objects** — `throw` raises any value; runtime errors are inspectable
      (`e.kind`, `e.message`) while still printing as their message; `finally` runs on
      both paths, and `try`/`finally` without a catch cleans up then re-raises.
- [x] **GC: track lists.** `ALLOCATED_LISTS` mirrors the dict registry, so a pure list
      cycle is reclaimed. 300k self-referential lists: **432.9 MB before, 9.2 MB
      after**. Registration stays O(1) — the scaling benchmark confirms both the
      one-big-list and many-small-lists curves stay linear and at parity.

### Object model — **done**

- [x] Operator overloading: `__add__`, `__sub__`, `__mul__`, `__div__`, `__floordiv__`,
      `__mod__`, `__pow__`, `__eq__`, `__lt__`, `__le__`, `__len__`, `__getitem__`,
      `__setitem__`, `__contains__`. `>` and `>=` reuse `__lt__`/`__le__` with the
      receiver swapped, so a class defines ordering once.
- [x] `super.method()`, static methods (`Class.method` resolves to the plain function,
      so a method without `self` is callable on the class), and `is` / `is not`.
- [x] Fixed a pre-existing virtual dispatch bug that `super` exposed: `BoundMethod`
      rebuilt the receiver using the class that *defined* the method rather than the
      object's actual class, so an inherited method calling back on `self` missed
      overrides.

- [x] `__str__`, via `Instruction::Str` — `str(x)` and each argument of `print`
      compile to it, so a class method can run where a `NativeFunction` could not
      call back into the VM. It does not nest: `print([obj])` still shows
      `<object Name>`.

- [x] Multiple inheritance with a C3 linearization, verified against CPython on the
      cooperative-`super` diamond that a depth-first walk gets wrong.

- [x] Decorators on functions and nested functions. Top-level `def`s are hoisted, so
      a decorator becomes a `f = dec(f)` statement emitted in the position the `def`
      appeared; a nested `def` binds in place, so its decorators wrap the closure
      directly. Methods are not yet covered.

Still open here: properties, decorators on methods.

## Stage 3 — The type system

- [x] Annotations: `x: int` alongside the older `x (int)`, and `-> T` on functions.
- [x] A real gradual checker. `BlazeType` carries the lattice (`List`, `Dict`, `Set`,
      `Tuple`, `Func`, `Custom`, `Any`) and `consistent_with` implements gradual
      typing's consistency relation — `Any ~ T` in both directions, and deliberately
      *not* transitive, so unannotated code passes through without unifying unrelated
      types. `collect_warnings` infers in two passes (signatures, then bodies) and
      reports arity, annotation, operator, and return mismatches.
- [x] Findings are warnings, never errors — chosen deliberately, so a gap in inference
      cannot block a working script. Only non-constant class-field initializers are a
      hard error.

Still open, and roughly the larger half:

- **Field types.** `PropertyAccess` always infers `Any`, so `self.x + 1` is unchecked.
  Needs per-class field types collected from `init` and from class-level initializers.
- **Narrowing.** `if x is nil { .. } else { .. }` does not refine `x` in either arm.
- **Method-call checking.** Arity and argument types are checked for free functions but
  not for method calls.
- **Algebraic data types and exhaustive `match`** — the actual differentiator, and the
  reason the rest of this stage is worth finishing first.

## Stage 4 — Tooling and ecosystem, in dependency order

`blaze-fmt` (needs only the parser — viable today) → `blaze-lsp` (needs Stage 3) →
`blaze-debug` → package manager with lockfile and integrity checking → a registry
**last**, and only if there is demand.

The C backend is now **honest but small**: it rejects anything outside its subset with a
line and column instead of lowering it to `val_nil()`, and `tests/c_backend.rs` compiles
what it accepts with a real C compiler and diffs the result against the interpreter. The
half still outstanding is invoking `cc` itself, and widening the subset — collections
first, since a backend without lists cannot express much. WASM should not start until
then.

Independent of the above, and good work whenever a larger stage is blocked:

- **Stdlib basics**: regex, datetime, csv, argparse, logging, pathlib, collections.
- **Diagnostics**: custom parser messages are currently swallowed by chumsky
  backtracking, so users see a generic "unexpected token".
- **Everyday syntax**: arbitrary-precision integers, non-string dict keys.
- **Stdlib depth**: `math` is complete (61/61 vs CPython). The rest are thin — no regex,
  datetime, csv, argparse, logging, pathlib, or collections.

## Deferred on purpose

**JIT** — revisit after the resolver, with fresh benchmarks; the 3–4× gap may largely
close without it. **Registry server**, **self-hosting**, and **WASM** — no user demand
and no foundation yet.

### A measured optimization lead, not yet taken

`Instruction` is **104 bytes**, and the dispatch loop does
`self.instructions[pc].clone()` on *every* step. The size comes from
`Instruction::Push(Value)` inheriting `Value`'s own 104 bytes, which in turn comes
from `Value::Class(String, Option<String>, HashMap<String, usize>, Rc<...>)` — a
variant that appears once per class and never in hot code.

Boxing `Class`'s payload would shrink `Value`, and therefore `Instruction`, to roughly
a third. Better still, the dispatch loop could borrow rather than clone. Either is a
contained change and both are worth measuring — but **only on a quiet machine**: this
was chased once on a loaded one and the readings ranged from 215 ms to 492 ms for the
*same binary*, in both directions. Interleave the two builds and take best-of-N.

---

## Verification

- `cargo test` — unit and golden tests. `BLESS=1 cargo test --test golden` regenerates
  expectations; always read the diff.
- `cargo run -- test` — the host-OS `.bl` scripts (FFI, subprocesses).
- CI matrix: Windows, Linux, macOS, plus a `--no-default-features` build.
- **Scaling benchmark** — build an n-element list for n from 5k to 200k and confirm the
  curve stays linear. This is what exposed a quadratic GC that made a 200k list take 88
  seconds; it now takes 0.5. Keep this permanently.
- **Benchmark tracking** vs CPython on `fib(25)`, a 1M loop, and a 200k list build.
  Baseline: 3–4× slower on all three.
- For the resolver: the golden suite is the safety net. It must pass **unchanged** —
  name resolution should not alter observable behaviour.

Two milestones are deliberately *not* verification steps: self-hosting (requires the C
backend to cover the whole language plus stdlib — years away) and "build a web server"
(there is no async and no HTTP server).
