# Blaze — Independent Technical Audit

**Subject:** Blaze v1.2.0, `john/blaze` at HEAD `bf070cb` plus the uncommitted working tree (+3,372 lines, mostly the freestanding C backend)
**Date:** 2026-11-27 · **Host:** Linux x86-64, i5-13420H
**Evidence:** every claim marked ✔ was reproduced; commands and raw outputs are in [AUDIT_RESULTS.md](AUDIT_RESULTS.md); programs are in [audit_tests/](audit_tests/).
**Method:** read the implementation, ran the existing suite (351/352 pass), wrote and ran 56 Blaze programs and a 118-case adversarial suite, benchmarked against CPython 3.14 / Node 24 / C, and attacked the embedding sandbox from a hostile Rust host. No implementation file was modified.

Legend: ✔ verified by running · 📖 verified by reading source · ⚠ inference/judgement.

---

## 1. Executive summary

**Where Blaze stands: a seriously engineered prototype. It is well past "toy" and not yet a language that someone other than its author can rely on.**

The implementation is far more careful than a typical hobby language.
- ✔ The numerics match CPython: bigints, float formatting, `//` and `%` sign rules, and `divmod`. My math program produced output identical to CPython's except for `true`/`True`.
- ✔ The test suite includes generated, CPython-derived corpora.
- ✔ The capability sandbox actually holds against file, network, process, and FFI access.
- ✔ There is a real formatter, a language server, a VS Code client, a REPL, a C embedding API tested under AddressSanitizer, and a bundler.

The basics are where it breaks. Problems a newcomer would hit in their first hour:

- ✔ **`not x` raises `RuntimeError` for every non-bool `x`.** `not []`, `not ""`, `not 0`, and `not nil` all fail ([vm.rs:2289-2294](src/vm.rs#L2289-L2294)). This has been true since the first commit. In a "Python-flavoured" language, this is the single most common idiom in conditionals.
- ✔ **A generator-function `__iter__`, Python's standard way to make a class iterable, is rejected** ([vm.rs:5202-5216](src/vm.rs#L5202-L5216)).
- ✔ **`input()` never signals end-of-file.** A read loop on piped input spins forever ([vm.rs:432-441](src/vm.rs#L432-L441)).
- ✔ **`for k in defaultdict(...)` never terminates**, and `sorted(Counter("aab"))` silently returns `[0, 0]`.
- ✔ **Parse time is exponential in nesting depth**, about ×1.9 per level. A call nested 12 deep takes 2.3 s to parse; 15 nested parentheses take 21 s. Since the LSP re-parses on every edit, this also stalls the editor.
- ✔ **Unbounded recursion has no limit.** It grew to 7.5 GB in 60 s before I stopped it. CPython raises `RecursionError` at depth 1,000.
- ✔ **The `sqlite` module has no parameter binding**, so every database program built with it is SQL-injectable by construction.
- ✔ **`import x as y` does not parse.**

Performance:
- ✔ About **2.75× slower than CPython 3.14** on the project's own benchmarks.
- ✔ **7× slower on floating-point code**, and **29× slower on character-by-character string processing**, because `s[i]` and `len(s)` are O(n).
- ✔ Start-up is excellent: about 8 ms, against 48 ms for CPython.

The working tree is pivoting toward the [ROADMAP](ROADMAP.md) goals: Arduino, OS kernels, wasm, and an ARC native runtime. It adds `struct`, `enum`, pointers, and `unsafe` to the C backend only. Those programs fail with `NameError` under `blaze run`, which is what currently breaks `tests/examples.rs`. ⚠ That direction is not supported by the architecture, and it is splitting the language into two dialects before the first one is sound.

**Overall score: 4.9 / 10 (weighted, §15).**

**Recommendation: narrow the scope.** Blaze has one credible niche: an embeddable, capability-sandboxed, Python-shaped scripting language for Rust and C hosts. To get there:
1. Fix the correctness floor (§17, Stage 1). It is mostly small, local work.
2. Harden the sandbox's resource limits.
3. Shelve the freestanding/systems track.

---

## 2. What Blaze actually is (verified, not taken from the README)

| Question | Answer | Evidence |
|---|---|---|
| Execution model | **Bytecode-compiled stack VM**, with a separate **C transpiler** for a small subset, plus a **bundler** that appends source to a copy of the interpreter | 📖 `compiler.rs` → `Vec<Instruction>` → `vm.rs`; `codegen.rs`; `bundle.rs` |
| Typing at run time | **Dynamic and strong.** `1 + "a"` is a `TypeError`. No implicit string↔number coercion. `bool` is numeric (`true + true == 2`) | ✔ `type_mismatch_add`, `bool_arith` |
| Static typing | **Gradual and advisory.** Warnings are printed and then ignored. `blaze check --strict/--freestanding` turns `Any` into errors but is only used by the C path | ✔ `typecheck_probe.bl`: 9/9 true positives, 0 false positives |
| Memory | Reference counting (`Rc<RefCell<…>>`) plus a mark-and-**clear** cycle collector over per-isolate registries | 📖 `gc_collect`; ✔ 200k cyclic pairs in 0.35 s |
| Concurrency | Cooperative `async`/`await` (`aio`: sleep, spawn, gather — no I/O). OS threads, each running a separately compiled isolate; values cross as JSON | ✔ 3.3× speedup on 4 workers |
| Grammar | Braces, no statement terminator, newlines ignored | 📖 `lexer.rs` skips whitespace; ✔ `x = 1` then `-1` on the next line parses as `x = 0` |

### Source → execution

```
.bl source
  │  lexer.rs (logos)            whitespace and comments skipped; invalid_spans is checked by every caller
  ▼
Token stream
  │  parser.rs (chumsky 0.9)     combinators with backtracking; desugaring in lambda.rs and dataclass.rs
  ▼
AST  Program{classes, structs*, enums*, functions, statements}        (* = WIP, C backend only)
  │
  ├─ names.rs                    undefined names and "no effect" statements  ─┐ warnings,
  ├─ typechecker.rs              gradual types, unions, narrowing, classes   ─┘ never blocking
  │
  ├─► PATH A: blaze run / REPL / embed / bundle
  │     resolver.rs   slots, cells, captures
  │     compiler.rs   flat Vec<Instruction> + parallel span array → peephole → fuse
  │     vm.rs         stack VM: fast_step/run_fast (i64 paths) → run_until (a 2,055-line match)
  │                   + GC + Isolate + Sandbox + stdlib.rs (native) + src/bl/*.bl (Blaze stdlib)
  │
  └─► PATH B: blaze compile/build <target>
        codegen.rs    unsupported_constructs() gate → hosted C (tagged-union Value runtime)
                      or freestanding C11 (structs, enums, pointers, volatile, asm)
        targets.rs    gcc / cc / MinGW / avr-gcc / clang --target=wasm32   (external)
```

### Size and shape

- 📖 48,090 lines in total: Rust in `src/`, `capi/`, and `bin/`, plus 4,600 lines of Blaze stdlib and the 381-line LSP.
- 📖 `vm.rs` is 8,538 lines; `typechecker.rs` 3,385; `stdlib.rs` 3,588; `codegen.rs` 2,782.
- 📖 84 commits between 2026-07-31 and 2026-11-22.
- 📖 The project's notes for implementers (`CLAUDE.md`, 150 KB) are unusually thorough about *why* each decision was made.
- 📖 User-facing documentation is `john/README.md`, a 965-line language tour. There is no language reference.

---

## 3. Language design

### 3.1 Syntax

Blaze is Python's expression and statement language with brace-delimited blocks: `def`, `class`, `for x in`, comprehensions, f-strings, `match`, decorators, `try/catch/finally`, `with`. It adds `??`, `?.`, `|>`, `..`/`..=`, and `T?` from C#, JavaScript, Elixir, Rust, and Swift.

**Genuinely good**
- It reads well and is immediately familiar to Python users.
- The optional `:` and the brace blocks remove indentation fragility.
- `?.`, `??`, and `T?` fit the nil-heavy style that the type checker understands. ✔ A guard like `if v != nil` narrows the type correctly.
- f-strings support the full format-spec mini-language, nested specs, and `!r`. ✔
- `match` has a closed pattern grammar that is distinct from expressions, which is the right design.

**Objectively problematic**

1. **No statement terminator and no significant newlines.** This is the most important design flaw in the language. ✔ Each of these is accepted:
   - `x = 1` followed by a line `-1` sets `x` to 0.
   - `f = print` followed by a line `(1)` calls `print(1)`.
   - `c = a b` becomes `c = a; b`, with only a "no effect" warning.

   JavaScript is notorious for ASI hazards, and Blaze has the same hazards with no ASI rule at all. The `CLAUDE.md` notes already document "a line starting with `*` or `-`" as a trap. Every operator that can be both prefix and infix (`-`, `+`, `*`, `(`, `[`) makes the grammar ambiguous across lines. It also explains why parse errors are poor: the parser can never be sure where a statement ended. Python avoids this with significant newlines, Go with automatic semicolons, and Rust and C with mandatory `;`.
2. **Hard keywords `match`/`case`** break the Python compatibility the language advertises. `match = 3` is a parse error.
3. **Python lookalikes that aren't Python.** The README says "Pasted Python mostly just runs". ✔ Every one of the following fails:
   - `not xs`
   - `import a as b`
   - `from m import *`
   - `import a, b`
   - `lambda a, b=2: ...`
   - `.5` and `5.`
   - `pass`
   - `__exit__(self, t, v, tb)`
   - a generator `__iter__`
   - `NotImplementedError`
   - `café = 1`

   Each one is a cliff that pasted code falls off.
4. The two type-annotation syntaxes (`x: int` and the older `x (int)`) look like a call. `fmt.rs` has to guess between them by position.

**Does it scale to large programs?** ⚠ Not yet:
- There is no import aliasing.
- Circular imports are refused outright, where CPython allows partial modules. ✔
- Module tracebacks mislabel files. ✔
- The type checker never blocks.
- Statement boundaries are implicit.

The module system itself is sound: a namespace dict per module, functions and classes namespaced, a shared module cache.

### 3.2 Variables and data types

| Area | Verdict | Evidence |
|---|---|---|
| Declarations / scope | Python rules: assignment declares, function-local unless `global`/`nonlocal`; closures capture by reference (late binding, as in Python) | ✔ `shadow_param`, `nonlocal`, `closure_late_binding` |
| Constants / mutability control | **None.** No `const`, no `Final`, no frozen collections except tuples | 📖 |
| Integers | `i64` that **promotes to bigint** on overflow; invariant enforced | ✔ `9223372036854775807 + 1`, `2 ** 10000000` |
| Floats | IEEE double; Python repr (shortest round-trip, `1e+30`); `ZeroDivisionError` even for float `/` (stricter than C, same as Python) | ✔ |
| Bool | Numeric (`true + true == 2`, `1 == true`) but **not usable as an index** (`[10,20][true]` → TypeError, Python allows) | ✔ |
| Strings | Immutable UTF-8 `Rc<str>`, full CPython method set; **O(n) indexing and `len`** | ✔ §8 |
| Characters | No char type (1-char strings), as Python | |
| Bytes | Real immutable `bytes`, `b"\xNN"`, `encode`/`decode` | 📖 + golden tests |
| Lists / tuples / sets / dicts | Reference-semantic list; insertion-ordered dict; sorted-iteration set; hashable keys incl. objects with `__hash__` | ✔ t4 |
| nil / optionals | `nil`, `T?`, `??`, `?.`, flow narrowing | ✔ |
| Conversions | Explicit only; error kinds mostly right (`int("12x")` ValueError) but `float("abc")` is a **TypeError** and `"%d" % "x"` a **RuntimeError** | ✔ |
| Runtime type checks | `type()`, `isinstance` (classes, builtin types, tuples) | ✔ |
| Generics | **None**, in the checker or anywhere else | ✔ `def first[T]` is a parse error |
| User types extending builtins | **Impossible**: `class L extends list` raises; `collections.*` are wrappers that are not `dict` | ✔ |

**Is the type system coherent?**
- Run-time typing is coherent and predictable, and it is CPython's model.
- The static layer is well behaved but weak. It never blocks, has no generics, and narrows only on a fixed list of syntactic forms.
- It is honest about all of this, which is the right gradual-typing choice.

**The missing fundamental is extensibility of the built-in types.** Because `list` and `dict` are not classes, `Counter`, `defaultdict`, and `OrderedDict` have to be wrappers. They are not dicts. They fall back to the legacy `__getitem__(0, 1, 2…)` iteration protocol, and that produced the infinite loop and the wrong `sorted()` answer.

---

## 4. Capability matrix

Categories: **1** fully supported · **2** supported but limited · **3** technically possible but impractical · **4** not supported · **5** impossible without external tools or extensions.

| Domain | Cat. | Basis |
|---|---|---|
| Scripts, automation, file manipulation | **2** | ✔ `fs` (walk, glob, copy, move), `process.run` with no shell, `sys.argv` and env, regex. Limited by the `input()` EOF bug, no import aliasing, and an `fs` API that isn't Python's (`read_file`, not `open().read()`; though `open()` does exist) |
| CLI tools | **2** | ✔ `argparse` exists; 8 ms start-up and `compile bundle` make distribution easy (a 15.7 MB binary) |
| Algorithms | **1** | ✔ t2 and t4 all correct |
| Mathematical computation | **1** | ✔ exact bigints, complete `math`, `fractions`, CPython-identical output |
| Text processing | **2** | ✔ regex (linear time) and the full `str` API, but char-indexing loops are O(n²) |
| Data processing (CSV/JSON) | **2** | ✔ csv, json (exact bigints, preserved order). Throughput is CPython-class or worse |
| Desktop / GUI | **2 on Windows, 4 elsewhere** | 📖 `tkinter`-like module over native-windows-gui. Not built on Linux or macOS |
| Web applications | **3** | ✔ a raw TCP HTTP/1.0 server works; there is no HTTP server library, routing, or TLS server |
| Backend servers / REST APIs | **3** | ✔ blocking and single-threaded. `aio` has no I/O. Threads can't share sockets (thread-local handle tables) |
| Database applications | **2 (unsafe)** | ✔ bundled SQLite works, but there is **no parameter binding** |
| Networking clients | **2** | 📖 TCP client, HTTP client via `ureq` (`net.http`, `http_get`), binary reads |
| OS interaction | **2** | ✔ process, env, cwd, platform |
| Hardware interaction / drivers | **5** | 📖 VM: none. WIP C backend: `volatile_read`/`write` and `asm` are emitted as C, and need a cross toolchain. ✔ Compiles with host `gcc -ffreestanding`; never run on a device |
| Pointers / manual memory | **4 (VM) / 5 (C path)** | ✔ `*mut u8` annotations parse but mean nothing in the VM; `struct` gives `NameError` |
| Embedded (MCU) | **5** | The VM needs `std` and a heap. Only the C emitter path is relevant, and it is unverified |
| Performance-critical code | **4** | ✔ 1–7× slower than CPython. No JIT, no vectorization |
| Scientific / numerical / matrices / large data | **3** | ✔ pure-interpreted floats are 7× slower than CPython. No array type. About 2× CPython's memory per object |
| Parallel computation | **2** | ✔ real parallelism (3.3× on 4 workers), but no shared state, JSON-only messages, and spawned threads see **no top-level imports**, which hangs naive programs |
| Procedural | **1** | ✔ |
| Object-oriented | **2** | ✔ C3 MRO, `super`, properties, classmethods, dunders, operator overloading, dataclasses. Cannot subclass builtins; there are no interfaces, protocols, or ABCs |
| Functional | **2** | ✔ closures, lazy `map`/`filter`/`zip`, `reduce`, `functools.partial`, `\|>`. Lambdas are single-expression and **can't take defaults** |
| Generic programming | **4** (static) | Duck typing works at run time; nothing checks it |
| Metaprogramming | **3** | ✔ function decorators, `getattr`/`setattr`/`vars`/`dir`. No `eval`/`exec`, no class decorators beyond `@dataclass`/`@total_ordering`, no wrapping method decorators (by design) |
| Asynchronous | **2** | ✔ `async`/`await`/`gather` are correct. The only awaitable I/O is sleep |
| Event-driven | **3** | GUI callbacks on Windows only |

---

## 5. Verified feature inventory

"Tested" here means tested by me, beyond the project's own suite. Severity is how much a defect in that feature costs a user.

| Feature | Impl. | Tested | Reliable | Limitations / defects found | Severity |
|---|---|---|---|---|---|
| Variables, assignment, unpacking, `*rest` | ✔ | ✔ | Yes | A line starting with `-`/`(`/`*` continues the previous statement | High (design) |
| Constants | ✗ | – | – | No `const`/`Final` | Low |
| Functions, defaults, kwargs, `*args`, `**kwargs`, kw-only | ✔ | ✔ | Yes | `def f(a, a)` accepted; defaults deep-copied per call (diverges from Python, deliberately) | Low |
| Return values / missing return | ✔ | ✔ | Yes | Implicit `nil` | – |
| Recursion | ✔ | ✔ | **No** | 1M frames fine, but **no limit**: infinite recursion eats all RAM | **Critical** |
| Closures, `nonlocal` | ✔ | ✔ | Yes | | – |
| Loops, `break`/`continue`, loop-`else` | ✔ | ✔ | Yes | | – |
| `if`/`elif`/`else`, ternary | ✔ | ✔ | Yes | | – |
| `not` | ✔ | ✔ | **No** | **Only accepts bool** | **Critical** |
| `match` | ✔ | ✔ | Yes | Keyword-only class patterns; hard keywords | Low |
| Exceptions, typed `catch`, `finally`, re-raise | ✔ | ✔ | Yes | `NotImplementedError`, `EOFError` missing; JSON errors are `RuntimeError` | Medium |
| Context managers | ✔ | ✔ | **Partial** | `__exit__` gets **zero arguments**; can't suppress exceptions | High |
| Structs / enums (VM) | ✗ | ✔ | – | WIP: C backend only; `NameError` in the VM | High (split dialect) |
| `enum` module | ✔ | ✔ | Partial | Not Python's: `class C extends Enum { A = 1 }` yields plain ints | Medium |
| Classes, inheritance, MRO, `super`, properties | ✔ | ✔ | Yes | | – |
| Interfaces / traits / ABCs | ✗ | ✔ | – | Duck typing only | Medium |
| Polymorphism, operator overloading | ✔ | ✔ | Yes | | – |
| Subclassing built-ins | ✗ | ✔ | – | Refused | High |
| Generics | ✗ | ✔ | – | | Medium |
| Modules, `import`, `from … import` | ✔ | ✔ | Yes | **No `as`, no comma lists, no `*`**; circular imports refused; traceback mislabels module frames | High |
| Packages (`blaze install`) | ✔ | 📖 | **No** | Raw file download from `main`, no versions/hashes/lockfile, `http://` accepted | High |
| Collections (list/dict/set/tuple/bytes) | ✔ | ✔ | Yes | Sets iterate sorted (deterministic) | – |
| `collections.*` (Counter, defaultdict, OrderedDict, deque) | ✔ | ✔ | **No** | Wrappers: iteration of defaultdict is infinite; `sorted(Counter)` wrong; `list(OrderedDict)` raises | **High** |
| Iterators / `__iter__`/`__next__` | ✔ | ✔ | **Partial** | A **generator `__iter__` is rejected** | **Critical** |
| Generators, `send`/`throw`/`yield from` | ✔ | ✔ | Yes | | – |
| Lambdas | ✔ | ✔ | Partial | **No default parameters** | Medium |
| String interpolation (f-strings, `%`, `format`) | ✔ | ✔ | Yes | | – |
| File I/O | ✔ | ✔ | Yes | | – |
| Standard input | ✔ | ✔ | **No** | **EOF never signalled**; leading whitespace stripped | **High** |
| Standard output | ✔ | ✔ | Yes | SIGPIPE handled | – |
| Networking | ✔ | ✔ | Yes (blocking) | No async sockets | Medium |
| `async`/`await` | ✔ | ✔ | Yes | No I/O awaitables | Medium |
| Threads | ✔ | ✔ | Partial | **Top-level imports are invisible in threads** → silent hang; `join` returns nil | High |
| Memory management (GC) | ✔ | ✔ | Yes | ~2× CPython's memory per object | Medium |
| Reflection | ✔ | ✔ | Yes | `getattr`/`setattr`/`hasattr`/`vars`/`dir`/`type`; no `eval` | Low |
| Testing (`blaze test`, `unittest`) | ✔ | ✔ | Partial | Failure report says `File "<unknown>"` | Medium |
| Debugging | ✗ | – | – | No debugger, no breakpoints, no DAP | High |
| Documentation generation | ✗ | – | – | None | Low |
| Formatter | ✔ | ✔ | Yes | Token-stream-preserving by construction | – |
| Language server | ✔ | 📖 + suite | Yes | Exposed to the exponential parser | High |

---

## 6. Test results summary

| Suite | Result |
|---|---|
| Project `cargo test --workspace` | **351 passed, 1 failed** (`tests/examples.rs`: the WIP freestanding examples crash in the VM and have no `.out`). Without `--no-fail-fast`, cargo stops there and skips golden, LSP, sandbox, and C-API |
| My Phase 5 programs (10 programs, 4 project modules) | All produce correct results, **but 6 needed workarounds** for language defects (`not`, generator `__iter__`, `dict(defaultdict)`, `import as`, thread imports, sqlite params) |
| Adversarial suite, 118 cases | 56 ok · 56 controlled errors · **2 SIGABRT · 2 Rust panics · 2 timeouts** (one is the deliberate infinite loop) |
| Embedding sandbox, 26 probes | Capabilities: **11/11 held**. Limits: 9 held; **4 escaped** (two abort the host, one 600 MB allocation allowed, parse-time DoS) |
| Cross-language benchmarks, 10 | All outputs agree across Blaze, CPython, Node, and C |

The CPython-derived corpora clearly work: the numerics are exact. What the suite misses is breadth on ordinary idioms. `not` on a list, a generator `__iter__`, and iterating a `defaultdict` are things any Python programmer writes on day one. They are absent from 205 golden files because the corpora were generated around specific features, not around common code.

---

## 7. Bugs discovered

Ranked by impact. "HEAD" means reproduced on a pristine build of the committed code (AUDIT_RESULTS §9).

| # | Severity | Bug | Location | Repro |
|---|---|---|---|---|
| B1 | **Critical** | `not x` raises for every non-bool (13 types tested) | [vm.rs:2289-2294](src/vm.rs#L2289-L2294) | `print(not [])` (HEAD) |
| B2 | **Critical** | Parse time exponential in nesting (~×1.9/level, all bracket kinds); also escapes the sandbox time limit | [parser.rs](src/parser.rs) grammar structure (chumsky backtracking) | depth 15 parens = 21 s (HEAD) |
| B3 | **Critical** | No recursion limit on the CLI. Infinite recursion consumes all memory and then aborts | `VM` call path; `Limits::depth` defaults to `None` | `def f() { return f() }` (HEAD) |
| B4 | **Critical** | A generator returned from `__iter__` is rejected | [vm.rs:5202-5216](src/vm.rs#L5202-L5216) | `breaking/iter_generator.bl` (HEAD) |
| B5 | **High** | `input()` at EOF returns `""` forever, so read loops hang. It also trims leading whitespace | [vm.rs:432-441](src/vm.rs#L432-L441) | `printf 'x\n' \| B run breaking/eof_input.bl` (HEAD) |
| B6 | **High** | `for k in defaultdict(...)` is infinite (inserts 0, 1, 2…); `dict(dd)` hangs; `sorted(Counter("aab")) == [0, 0]`; `list(OrderedDict)` raises | [collections.bl:113-220](src/bl/collections.bl#L113) + the legacy iteration fallback | `breaking/defaultdict_for.bl` (HEAD) |
| B7 | **High** | `sqlite.execute`/`query` ignore binding parameters, so programs must concatenate SQL | [stdlib.rs:3054-3077](src/stdlib.rs#L3054-L3077) | `security/sqlite_injection.bl` (HEAD) |
| B8 | **High** | Hostile scripts abort an embedding host: `[0] * 4e8` and `struct.pack("1000000000x")` try 12 GB allocations; `heap_objects` doesn't count bytes | repetition cap, `struct_mod.rs`, Rust's abort on OOM | `security/embed_probe` |
| B9 | **High** | `__exit__` is called with no arguments, so Python-style context managers fail and can't suppress exceptions | [vm.rs:3338](src/vm.rs#L3338) | (HEAD) |
| B10 | **High** | Spawned threads don't see top-level imports. The worker dies, `join_all` succeeds, and `thread.get` blocks forever | [stdlib.rs:2473](src/stdlib.rs#L2473) | `realworld/threads_toplevel_import_hang.bl` |
| B11 | **High** | String `s[i]` and `len(s)` are O(n) (no ASCII fast path, no cached length) | [vm.rs:3294-3302](src/vm.rs#L3294-L3302), [vm.rs:419](src/vm.rs#L419) | 80k chars: 1.5 s |
| B12 | High | `examples/` test fails on the working tree | `examples/{hello_kernel,web_counter,arduino_blink}.bl` | `cargo test --test examples` |
| B13 | Medium | A 100k-term expression overflows the native stack (abort); 5,000 nested lists or 20,000 parens panic in `stacker` | parser / AST recursion | `breaking/cases/*` |
| B14 | Medium | Module-frame tracebacks name the wrong file and quote the wrong text; a method frame was reported at the caller's line | traceback builder | `breaking/circular/` |
| B15 | Medium | `import a as b`, `import a, b`, `from m import *`, `from m import (a)` don't parse | parser import rule | ✔ |
| B16 | Medium | `lambda a, b=2:`, `.5`, `5.`, `pass`, Unicode identifiers don't parse/exist | parser/lexer | ✔ |
| B17 | Medium | sqlite rows come back as dicts with **random key order** | `stdlib.rs` query row building | `sqlite_injection.bl` |
| B18 | Medium | `blaze check --advisory` reports "passed" and prints none of the warnings `run` prints; `blaze check` defaults to `--strict`, so it fails every untyped script | [main.rs](src/main.rs) `run_check` | ✔ |
| B19 | Medium | Parse errors report the wrong position (missing `]` on line 1 → "unexpected Assign" at 1:3) and name internal tokens (`KwAs`, `RightParen`) | chumsky error reporting | `diagnostics/syntax2.bl` |
| B20 | Low | `ffi` returns a NULL `char*` as the literal string `""`, quotes included | [ffi.rs:111](src/ffi.rs#L111) | `security/ffi_segfault.bl` |
| B21 | Low | Plain native builtins ignore extra arguments (`len("abc", 99) == 3`) and give inconsistent messages (`Len called on…` vs `len() called on…`, Debug-formatted values) | `vm.rs` builtins | ✔ |
| B22 | Low | `def f(a, a)` is accepted | parser | ✔ |
| B23 | Low | A tuple renders as `([1, 2])` in an index-assignment error | vm.rs | ✔ |
| B24 | Low | `blaze test` failure shows `File "<unknown>"` | `run_tests` | ✔ |
| B25 | Low | On Linux, `blaze compile exe` means a Windows `.exe` | targets.rs | ✔ |

---

## 8. Performance

Full tables are in AUDIT_RESULTS §5. All numbers are CPU time, best of 5, on a loaded 12-thread machine.

| Workload | Blaze ÷ CPython 3.14 | Blaze ÷ Node 24 | Blaze ÷ C -O2 |
|---|---|---|---|
| Start-up | **0.17×** (8 vs 48 ms) | 0.17× | 4× |
| Integer loop (10M) | 1.01× | 6.2× | 23× |
| Recursive `fib(30)` | 1.45× | 4.0× | 53× |
| Function calls (3M) | 1.57× | 6.8× | 69× |
| Sort 500k ints | 1.09× | 1.4× | 4× |
| Dicts (300k) | 2.52× | 3.7× | – |
| Strings (split/join/replace) | 2.54× | 1.3× | – |
| Objects (300k alloc + method) | 3.49× | 3.4× | – |
| **Float math (mandelbrot)** | **7.10×** | 32× | 173× |
| **Char-indexing scan** | **28.9×** | 28× | – |
| The project's own suite | 2.75× (geomean, "work") | | |

**Memory:** 129 MB against CPython's 60 MB for 300k small objects; 53 MB against 40 MB for dicts.

**Scaling:** appends, slices, and split are linear. String indexing is quadratic. `s += c` is quadratic, but CPython is too in that form. Parse time is exponential in nesting depth.

**C backend** (`blaze compile host`):
- fib runs 2.2× faster than the VM.
- A 10M-iteration `for` uses **314 MB**, because `range` is materialised as a list of boxed values ([loop.c:382](audit_tests/bench/cback/loop.c#L382)).
- It refuses `and`, `+=`, and the conditional expression, so most of these benchmarks can't be compiled at all.

### Where the time goes

| Bottleneck | Origin | Evidence |
|---|---|---|
| Floats 7× slower | **Implementation.** `fast_step` and the fused instructions cover only `i64`, so every float op goes through the general 2,000-line dispatch | 📖 the `fast_step` docs list "`+ - * %` and the comparisons on two `i64`s" |
| O(n) string ops | **Data-structure choice**: `Rc<str>` with no ASCII flag or char index | [vm.rs:3294](src/vm.rs#L3294) |
| Objects 3.5× and 2× memory | **Runtime design.** Every object is `Rc<RefCell<FieldMap>>` plus a GC-registry entry, and fields are keyed by `Key::Str`. There are no hidden classes or slot layouts | 📖 `fieldmap.rs`, `new_object` |
| Calls 1.6× | **Interpreter architecture**: a stack VM over a large `Value` enum, with each call through `CallDynamic` dispatch | 📖 |
| Integer loops at parity | The `i64` fast path works | ✔ |

The integer fast paths show the author knows how to make this VM fast. The gaps are uneven coverage, not a ceiling. ⚠ Realistic headroom with the current architecture is roughly CPython parity to 2× faster. Matching Node would need a JIT or a radically different value representation.

---

## 9. Security

**Can it safely run untrusted programs?**
- **On the command line: no, and it doesn't claim to.** The CLI grants every capability, like `python`.
- **Embedded: the permission model is sound but the resource model is not.** A hostile script can't read files or open sockets, but it can **kill the host process**.

| Area | Finding | Severity |
|---|---|---|
| Capability gating (files, net, process, FFI, threads, env, stdin, disk imports, GUI) | ✔ Every route probed was refused with a catchable `PermissionError` | Strength |
| `sys.exit` in an engine | ✔ Raises `SystemExit` to the host, which survives | Strength |
| Time, step, depth, and object limits; interrupts | ✔ Hold, and can't be caught by the script | Strength |
| **Single huge allocation** | ✔ `[0] * 4e8` and `struct.pack("1000000000x")` → `memory allocation … failed` → **host abort**. `"ab" * 3e8` (600 MB) is allowed | **High** |
| **Parse-time DoS** | ✔ 18 nested parens take 25.8 s under a 2 s limit, because the parser runs before the limits apply | **High** |
| Unbounded recursion (CLI) | ✔ 7.5 GB and still rising | High (DoS) |
| Native-stack exhaustion | ✔ A deep expression aborts with "stack overflow" (not catchable) | Medium |
| SQL injection | ✔ No parameter binding exists | **High** |
| Supply chain (`blaze install`) | 📖 `http://` allowed; no hash, signature, version, or lockfile; fetches the `main` branch HEAD; the capability manifest in `blaze.json` is **never enforced** (`validate_capabilities` has no caller) | **High** if anyone uses it |
| FFI | ✔ `strlen(1)` → SIGSEGV. Fixed 4-argument transmute; a 5th argument is silently dropped; int and float can't be mixed | Expected for an FFI, but it should be documented as fully unsafe |
| Shell injection | ✔ `process.run` uses `execvp`-style `Command::new`, with no shell | Strength |
| Regex DoS | ✔ Linear-time engine | Strength |
| Path traversal in `bpm` | 📖 The filename is reduced to the last URL segment, so I found no traversal | OK |
| Rust memory safety | 📖 `unsafe` only in FFI, the Windows GUI, the C API (38 sites, tested under ASan), and one `signal()` call | Strength |
| Dependency advisories | **Not checked** (`cargo-audit` is not installed) | Unknown |

---

## 10. Standard library

**Breadth is good for a hobby project.**
- 15 native modules: `sys`, `math`, `fs`, `time`, `random`, `json`, `net`, `thread`, `crypto`, `regex`, `sqlite`, `ffi`, `process`, `struct`, `aio`, plus a Windows-only `tkinter`.
- 23 modules written in Blaze: `collections`, `itertools`, `functools`, `statistics`, `csv`, `datetime`, `argparse`, `logging`, `unittest`, `fractions`, `heapq`, `bisect`, `textwrap`, `urllib`, `shlex`, `copy`, `enum`, `io`, `operator`, `pprint`, `string`, `typing`, `dataclasses`.

| Area | Quality | Notes |
|---|---|---|
| Strings / math | **Very good** | The full CPython `str` method set; all 61 `math` names, checked to under 1e-13 |
| Collections | **Poor** | Wrappers that aren't dicts; broken iteration (B6) |
| fs / OS | Good | Sorted, deterministic directory listings; pure path functions. Names diverge from Python's |
| Time / date | Fair | UTC only, no `strftime` in `time`; `datetime` exists in Blaze |
| Networking | Fair | Blocking TCP and an HTTP client; no server framework, TLS server, or async sockets |
| JSON | Good | Exact bigints, order preserved; errors are `RuntimeError` |
| Random / crypto | Good | Seedable; SHA-2, HMAC, constant-time compare, UUID |
| Regex | Good | Linear time; its own API names (`regex.test`, `find_all`), not `re` |
| sqlite | **Unsafe** | No binding; random column order |
| Error handling | Good | A real hierarchy and typed catches, but some kinds are missing |
| Logging / testing | Fair | `logging` and `unittest` exist; `unittest` can't discover tests by reflection |

API consistency is the weak point. Half of the library imitates Python (`collections`, `json.dumps`, `open`), and the other half is its own design (`fs.read_file`, `regex.test`, `thread.spawn("name", [args])` taking a function *name*). Code written by a Python user won't run, and code written for Blaze won't port.

**Essential missing pieces:** parameterised SQL, async I/O, an HTTP server, `subprocess` with pipes and streaming, a `pathlib`-like path object, subclassable `dict`/`list`, `EOFError`/`NotImplementedError`, and `eval`.

---

## 11. Tooling and ecosystem

| Tool | State | Verdict |
|---|---|---|
| CLI (`run/check/build/fmt/test/install/lsp/new/version`) | ✔ works; consistent non-zero exits | Good; `check` defaults are wrong (B18) |
| REPL | ✔ multi-line definitions, echo, `_`, recovery after errors | Good |
| Syntax highlighting | 📖 TextMate grammar (VS Code), IDLE uses the real lexer | Good |
| Language server | ✔ diagnostics, outline, go-to-definition across imports, references, rename, completion; suite passes | **Impressive** for the project's size; vulnerable to B2 |
| VS Code extension | 📖 dependency-free client, tested against the real server; **unpublished** | Good |
| Formatter | ✔ token-preserving and idempotent, keeps comments | **Very good** |
| Linter | Undefined names, "no effect", and type warnings | Fair |
| Debugger | **None** | Major gap |
| Package manager | Toy (single-file download, no versions) | Poor |
| Build system / scaffolding | `blaze new` with 3 templates; `compile bundle` | Fair |
| Testing framework | `blaze test`, `unittest.bl` | Fair (B24) |
| Documentation | `john/README.md` tour; no reference or spec; the 150 KB implementer notes aren't user docs | Fair |
| Cross-platform | CI on Windows, Linux, and macOS; GUI Windows-only | Good |
| Ecosystem (third-party libraries, community) | **None** | 1/10 |

How hard is starting a real project? Easy to start; you hit a wall within days:
- no aliased imports
- broken collection wrappers
- no debugger
- no dependency versioning
- defects in the basics like `not` and `input()`

**The ecosystem is theoretical.**

---

## 12. Developer experience

**A newcomer** gets a single binary, `hello world` in seconds, and friendly runtime tracebacks with source lines. Checker warnings come with suggestions ("Did you mean 'x'?"). The README tour is clear.

Then they write `if not items {`, and it crashes with `RuntimeError: Type mismatch in Not`. That message names an instruction, not the problem. Parse errors point at the wrong token in the wrong place. An extra newline before `-1` silently changes the arithmetic.

⚠ **For a beginner, the error experience is worse than Python's**, even though Blaze's runtime tracebacks are as good.

**An experienced programmer** gets an expressive Python core with nice additions: `?.`, `??`, `|>`, and `match`.

Against that:
- Performance is below CPython.
- There's no static guarantee, since types are advisory.
- Most Python habits work, so the remaining ones fail by surprise.
- There's no debugger, no library ecosystem, and no packaging story.

Predictability is the biggest problem: you can't trust which pieces of Python will work.

**Would a developer choose Blaze over Python, C++, Rust, Go, or JavaScript today?**
- **No, for general-purpose work.** Python dominates on every axis except start-up time.
- **The one plausible case is embedding**: a Rust or C application that wants a user-scriptable, Python-shaped language with capability sandboxing and a small, fast-starting interpreter. There Blaze competes with Rhai, Rune, Koto, Lua/Luau, starlark-rust, and RustPython.
  - Its edge over starlark-rust: classes, exceptions, generators, and async.
  - Its edge over RustPython: a real capability sandbox and an 8 ms start-up.
  - It **can't** be chosen even for this until B8 (host aborts) and B2 (parse DoS) are fixed, because the sandbox is the point.

---

## 13. Architecture and technical debt

**Strengths of the implementation:**
- Clean stage separation: lexer, parser, checker, resolver, compiler, VM.
- An isolate design that allows multiple interpreters per thread.
- Thoughtful GC rooting, with each root documented alongside the bug it once caused.
- Fused instructions that never move a jump target.
- An embedding API and a C API with clear ownership rules.
- The formatter's correctness-by-construction.
- Decisions recorded with their rationale.

This is not careless code.

| # | Class | Issue | Why it matters |
|---|---|---|---|
| D1 | **Critical** | **The grammar has no statement terminator and newlines are insignificant** | Causes silent misparses and poor error positions, and constrains every future syntax addition (each new prefix operator becomes a cross-line hazard). It is the root of B19 |
| D2 | **Critical** | **The parser backtracks exponentially** (the chumsky 0.9 combinator structure; alternatives re-parse shared prefixes) | Makes the LSP and the sandbox DoS-able; caps the realistic nesting of expressions. The project's notes say 2,000 levels parse, which is true only for a shape that doesn't trigger the blow-up |
| D3 | **High** | **Built-in types aren't classes** | Forces the wrapper collections (B6), blocks subclassing, and makes `isinstance(counter, dict)` false. Every Python-compat feature runs into this |
| D4 | **High** | **The error system is stringly typed**: 157 `Result<_, String>` signatures, with the kind recovered by `split_once(": ")` | Fragile, untyped, loses structure. It works today only through convention |
| D5 | **High** | **Monolithic VM**: `vm.rs` is 8,538 lines and `run_until` is a 2,055-line `match` inside a closure (a ~145 KB stack frame, which is why a 64 MB interpreter thread is needed) | Hard to test in isolation and hard to optimise per-type (see the float gap) |
| D6 | **High** | **Two execution backends with different languages**: the VM, and a C path that supports a strict subset in hosted mode and a *different* language (structs, enums, pointers, unsafe) in freestanding mode | Any feature now needs two implementations or a new divergence. The WIP already breaks the example suite |
| D7 | **High** | **No default resource ceilings** (recursion, single allocations); Rust aborts on OOM | Turns user mistakes into machine-wide memory exhaustion and hostile input into host crashes |
| D8 | Medium | Thread model: re-compile the source per thread, skip top-level statements, marshal through JSON, keep resources in thread-local integer handle tables | Surprising semantics (B10); sockets and DB handles can't move between threads |
| D9 | Medium | `NativeFunction` is `fn(Vec<Value>)` with no names or arity | Extra arguments are ignored, keywords refused, messages inconsistent |
| D10 | Medium | Native module APIs are half Python-shaped and half not | Undermines the "pasted Python runs" positioning |
| D11 | Medium | Uncommitted 3.4k-line WIP sits in the working tree with a failing test | Risk of losing work; muddies `master` |
| D12 | Low | Dead instructions (`Call` is `unreachable!`; `And`/`Or` unused), 51 `unreachable!`/`panic!` sites, 187 `unwrap()`s | Each `unreachable!` is a potential abort if an invariant breaks |
| D13 | Low | Internal names leak into errors (`KwAs`, `Type mismatch in Not`, Debug-formatted values) | Diagnostics quality |
| D14 | Cosmetic | Emoji in CLI output | Breaks some terminals and log grepping; taste |

---

## 14. Comparison with established languages

Scores out of 10 as I judge them for each language's *intended* use. Blaze is scored on what it does today.

| Category | Blaze | Python | C++ | Rust | Go | JavaScript |
|---|---|---|---|---|---|---|
| Ease of learning | 6 | 9 | 3 | 3 | 8 | 7 |
| Syntax | 6 | 8 | 4 | 6 | 7 | 6 |
| Performance | 3 | 3 | 10 | 10 | 8 | 7 |
| Type safety | 3 | 4 (with mypy 6) | 6 | 10 | 8 | 3 (TS 7) |
| Memory management | 5 | 6 | 4 | 10 | 8 | 7 |
| Systems programming | 1 | 2 | 10 | 10 | 7 | 1 |
| Application development | 3 | 9 | 7 | 7 | 8 | 9 |
| Tooling | 6 | 9 | 7 | 10 | 10 | 9 |
| Standard library | 5 | 10 | 6 | 7 | 9 | 6 |
| Ecosystem | 1 | 10 | 9 | 9 | 9 | 10 |
| Error handling | 6 | 8 | 5 | 10 | 7 | 6 |
| Scalability (large codebases) | 3 | 6 | 8 | 9 | 9 | 6 |
| Developer productivity | 4 | 9 | 5 | 6 | 8 | 8 |

**What Blaze does better than Python:**
- Start-up (8 ms against 48).
- A capability sandbox built into the interpreter.
- An embeddable multi-isolate engine with a C API.
- `?.`, `??`, and `|>`.
- One self-contained binary, including bundling.

**What it does worse:** everything else, most importantly correctness on common idioms, speed, and the ecosystem.

**Against Rust, C++, and Go:** Blaze isn't in the same category. The systems ambitions in `ROADMAP.md` have no working implementation behind them.

**Competitive advantage today: none for general use.** The embedding niche is a *potential* advantage that is still blocked by B2 and B8.

---

## 15. Scorecard

The weighting reflects that a language people can't trust has little value whatever else it does well: **correctness and reliability ×3**; type system, runtime architecture, performance, memory management, security, and diagnostics ×2; everything else ×1; overall excluded. Weighted mean = **4.85** (unweighted 4.96).

| # | Category | Score | Reason and evidence | Biggest weakness |
|---|---|---|---|---|
| 1 | Syntax design | **6** | Familiar Python-with-braces; good additions (`?.`, `??`, `match`) ✔ | No terminators: `x = 1⏎-1` → 0 ✔ |
| 2 | Readability | **7** | Reads like Python; the formatter enforces a style ✔ | Line-continuation surprises |
| 3 | Ease of learning | **6** | Instant for Python users; README tour | Python habits fail unpredictably (`not`, `import as`) |
| 4 | Expressiveness | **7** | Generators, `async`, `match`, comprehensions, closures, operator overloading, dataclasses ✔ | No generics, no lambda defaults, can't subclass builtins |
| 5 | Type system | **5** | Coherent dynamic typing; a gradual checker with unions and narrowing, 9/9 with no false positives ✔ | Advisory only; no generics |
| 6 | Reliability | **3** | Common idioms crash or hang (B1, B4, B5, B6, B10); OOM on recursion ✔ | `not` on non-bools |
| 7 | Correctness | **5** | Numerics identical to CPython ✔; most semantics right | Wrong answers (`sorted(Counter)`), divergent protocols (`__exit__`) |
| 8 | Error diagnostics | **6** | Good tracebacks with source; checker suggestions ✔ | Parse errors mislocated and use internal token names ✔ |
| 9 | Runtime architecture | **6** | Isolates, documented GC roots, fused ops, embed API 📖 | 2,055-line dispatch, stringly-typed errors, builtins aren't classes |
| 10 | Performance | **4** | Integer code at CPython parity, start-up 6× faster ✔ | Floats 7×, strings 29× slower than CPython ✔ |
| 11 | Memory management | **5** | RC plus a cycle collector works, linear building ✔ | 2× CPython's memory per object; no recursion ceiling |
| 12 | Security | **4** | The capability model holds (11/11) ✔ | Host abort on allocation; parse DoS; SQL without binding |
| 13 | Standard library | **5** | Broad: 38 modules ✔ | Broken collections, unsafe sqlite, inconsistent APIs |
| 14 | Programming capabilities | **5** | Good for scripts, algorithms, and maths ✔ | Servers, data, and science impractical |
| 15 | Systems capabilities | **1** | WIP C emission only, never run on a target ✔ | No VM support at all; two dialects |
| 16 | Application development | **3** | CLI tools and a blocking server work ✔ | No async I/O, GUI Windows-only, no web stack |
| 17 | Developer experience | **5** | Fast start, REPL, formatter, LSP ✔ | No debugger; surprising failures |
| 18 | Tooling | **7** | Formatter, LSP, VS Code, REPL, bundler, C API: well above hobby level ✔ | No debugger; toy package manager |
| 19 | Documentation | **5** | Clear README tour; superb implementer rationale 📖 | No language reference or spec; the docs over-claim Python compatibility |
| 20 | Extensibility | **6** | Embed and C APIs, a documented "adding things" path 📖 | `NativeFunction` has no names or arity |
| 21 | Maintainability | **6** | 350 tests, recorded rationale, CI on 3 OSes 📖 | Giant files, a single author, WIP in the tree |
| 22 | Scalability | **4** | A sound module namespace design 📖 | No `import as`; circular imports refused; advisory types |
| 23 | Testing maturity | **7** | Golden, CPython-derived, differential C, ASan, LSP-over-pipes 📖 | Missed `not []` and a generator `__iter__`: thin coverage of ordinary code |
| 24 | Ecosystem readiness | **1** | — | No packages, registry, versioning, or community |
| 25 | **Overall language quality** | **4.9** | Weighted mean above | The correctness floor |

---

## 16. Identity

**What Blaze is right now:** a Python-flavoured **general scripting language and an experimental platform**. It's been built feature by feature with impressive care, and it's now trying to become a systems language at the same time.

- **The strongest potential niche** is an **embeddable, sandboxed scripting language for Rust and C hosts**: plugin systems, game or tool scripting, user-defined rules and automation in an application. Every hard part of that niche already exists: isolates, capabilities, limits, interrupts, structured host errors, a C API under ASan, and an 8 ms start-up.
- **The most compelling features** are the capability sandbox, the embed and C APIs, exact Python numerics, the token-preserving formatter, and an LSP written in the language itself.
- **The unique characteristics** are full Python-style semantics (classes, exceptions, generators, async) together with a capability sandbox. starlark-rust deliberately leaves those semantics out, and RustPython and CPython have no such sandbox. That combination is a genuine differentiator.
- **The weakest areas** are correctness on common idioms, the parser, the resource limits, performance outside integers, and the ecosystem.
- **Does the current direction make sense?** ⚠ **No.** The ROADMAP aims at "Arduino, OS kernels, full-stack wasm, ARC native runtime, security by default", all at once. The architecture underneath is a dynamically typed, `Rc<RefCell>`, GC-backed VM, so none of that inherits from what exists. The freestanding work is effectively a second compiler for a second language that shares only a parser. Meanwhile `not []` crashes.
- **Does the architecture support those ambitions?** It supports the embedding niche well. It does not support systems programming.

---

## 17. Roadmap

Ordered strictly by foundational value. Difficulty: S (≤ 1 day), M (days), L (weeks), XL (months). Priority: P0 (do now) to P3.

### Stage 1 — Critical fixes (correctness floor)

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| `not` uses the same truthiness as `JumpIfFalse` | B1: the most common conditional idiom crashes | – | S | P0 | Very high |
| Accept `Value::Generator` from `__iter__` | B4: the standard iterable-class idiom | – | S | P0 | High |
| `input()` raises `EOFError` at EOF; strip only the newline | B5: read loops hang | add `EOFError` | S | P0 | High |
| Default recursion limit on the CLI (e.g. 10k frames → `RecursionError`) | B3: user mistakes exhaust the machine | – | S | P0 | High |
| sqlite parameter binding (`execute(db, sql, params)`); ordered row dicts | B7, B17 | – | S | P0 | High (security) |
| Collections: `__iter__`/`keys`/`items` on every wrapper; `Counter` iterating keys; a regression test for `for`, `list`, `sorted`, `dict()` on each | B6 | – | S | P0 | High |
| Threads: run top-level `import`s (not other statements) in spawned isolates, **or** fail loudly at spawn; surface worker errors to `join` | B10 | – | M | P1 | Medium |
| Fix the parser's exponential backtracking: restructure the alternatives that share prefixes (parenthesised expressions, tuples, generator expressions, calls), or replace the expression layer with a Pratt parser. Add a test that 200-deep nesting parses in under 100 ms | B2, also unblocks LSP robustness | – | M–L | **P0** | Very high |
| Allocation guards: size-check repetition, `struct.pack`, and list/bytes growth against a byte budget; use `try_reserve` so failure is a `MemoryError`; run parsing under the time limit | B8, sandbox credibility | – | M | P0 (for embedding) | Very high |
| Commit or relocate the freestanding examples so `cargo test` is green | B12 | – | S | P0 | Medium |
| Fix module-frame file attribution in tracebacks | B14 | – | S | P1 | Medium |

### Stage 2 — Core language maturity

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| **Decide statement boundaries.** Make a newline terminate a statement outside brackets (Go/Python rule), keeping `;`. The formatter already preserves lines, so existing code reformats unchanged | D1: removes a whole class of silent misparses; enables good parse errors | parser restructure | L | P1 | Very high |
| `import a as b`, `from m import x as y`, `import a, b` | Large programs and pasted code | – | S | P1 | High |
| Full context-manager protocol: `__exit__(type, value, tb)`, truthy return suppresses | Python compatibility, resource safety | – | S | P1 | Medium |
| Lambda defaults, `.5`/`5.` literals, `pass`, `NotImplementedError`/`EOFError`/`UnicodeDecodeError`, a duplicate-parameter error | Remove pasted-code cliffs | – | S each | P1 | Medium |
| O(1) string indexing: an ASCII flag (byte index) or a cached char count plus a lazy index | B11 | – | M | P1 | High for text code |
| Make `list`/`dict`/`set` subclassable (builtin types as real classes, or a "base storage" slot on objects) | D3: lets `collections` be real dicts | VM object model | L | P2 | High |
| Generics in the checker (at least `list[T]`/`dict[K, V]` flowing through calls) | Makes the type layer useful at scale | – | L | P2 | Medium |
| Circular imports with partially initialised modules (CPython semantics) | Large codebases | – | M | P3 | Low–Medium |

### Stage 3 — Developer experience

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| Parse errors: correct position (furthest failure), human token names, "expected X", the location of the open delimiter | B19 | Stage 1 parser work | M | P1 | High |
| `blaze check` defaults to advisory and prints every warning; strict mode is opt-in | B18 | – | S | P1 | Medium |
| Warnings carry real columns (expression spans) | Precision | AST spans | M | P2 | Medium |
| `blaze test`: file, line, and assertion text | B24 | – | S | P2 | Medium |
| A debugger: breakpoints/step/inspect in the VM, exposed over DAP to VS Code | The biggest missing tool | span map already exists | L | P2 | High |
| A language reference, with a "differences from Python" page that is *generated from tests* | Honest documentation | – | M | P2 | High |
| Normalise runtime error kinds and messages (no Debug formatting, consistent `TypeError` vs `RuntimeError`) | Predictability | D4 | M | P2 | Medium |

### Stage 4 — Capability expansion (only after Stages 1–3)

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| Async I/O in `aio`: non-blocking sockets and timers on one reactor (mio) | Makes servers practical | – | L | P2 | High |
| Typed native-function signatures (names, arity, defaults) for *all* builtins | D9: consistent errors and kwargs | – | M | P2 | Medium |
| A small HTTP server module | Removes the main application-dev blocker | async I/O | M | P3 | Medium |
| Thread handles that can cross threads (process-global tables for sockets) | Parallel servers | – | M | P3 | Medium |
| FFI with declared signatures via libffi, documented as `unsafe` | Correctness of the FFI | – | M | P3 | Low–Medium |
| `eval`/`exec` (gated by a capability) | Metaprogramming, REPL tooling | – | S | P3 | Low |

### Stage 5 — Performance

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| Float fast paths (`fast_step` and fused ops for `f64` and mixed int/float) | Closes the 7× float gap | – | S–M | P1 | High for numerics |
| Object shapes (hidden classes) with slot vectors instead of a `FieldMap` per object | 3.5× time and 2× memory on objects | – | L | P2 | High |
| Split `run_until` by instruction family; benchmark the dispatch shape | D5, enables per-type specialisation | – | L | P3 | Medium |
| C backend: lazy `range`, `and`/`or`, `+=`, ternary | Make the existing backend usable on real code | – | M | P3 | Medium |
| (Later) a NaN-boxed or tagged-pointer `Value` | 1.5–2× more on everything | big refactor | XL | P3 | High |

### Stage 6 — Ecosystem

| What | Why | Deps | Diff. | Pri. | Impact |
|---|---|---|---|---|---|
| Package manager: a manifest with versions, a lockfile with SHA-256, HTTPS only, and **enforced** capability manifests | Supply-chain safety; it currently does nothing protective | – | L | P2 | High |
| Publish the VS Code extension | Visibility | – | S | P2 | Medium |
| A wasm playground (the VM already builds without C; add `wasm32-unknown-unknown`) | Zero-install trial; the best marketing for an embeddable language | – | M | P2 | High |
| An embedding guide plus a crates.io release of `blaze::embed` and `libblaze_embed` | The niche's real users are host developers | Stage 1 sandbox fixes | M | P1 | High |
| A versioned language spec and a 1.0 stability promise | Trust | Stages 1–3 | L | P3 | High |

**Explicitly deprioritised:** the freestanding, Arduino, kernel, and wasm-native backends, the ARC native runtime, and Windows-only IDLE and tkinter. Each is a large, permanent maintenance cost, and none of them strengthens the core.

---

## 18. Final verdict

**1. How good is it right now?**
A carefully engineered interpreter with a correctness floor that isn't finished. Exact numerics, a sound module and closure model, and good tooling sit next to day-one idioms that crash (`not []`), hang (`input()` at EOF, iterating a `defaultdict`), or give wrong answers (`sorted(Counter)`). Today it is **a promising prototype, at the top of the "functional experimental language" band**: clearly not a toy, and not yet genuinely capable.

**2. How powerful is it?**
For scripts, algorithms, exact maths, text and CSV/JSON processing, small blocking network tools, and SQLite (carefully), it's real. It's impractical for servers, numerics, large data, and GUIs off Windows. It has no actual systems capability.

**3. Is it usable by someone besides its creator?**
For small scripts, yes, with a list of things to avoid. For anything sustained, not yet: they'll hit B1, B4–B6, B15, and the parse-error quality within a week, and there's no debugger or package ecosystem to fall back on.

**4. Is it reliable?**
Not yet. The core VM is solid where it's tested, but common paths aren't tested, and failure modes include unbounded memory growth and process aborts. Nothing it does should be trusted with data you can't regenerate.

**5. Is the implementation technically impressive?**
**Yes, as engineering.**
- The GC rooting discipline.
- Fused instructions that preserve jump targets.
- A formatter that proves it preserves the token stream.
- CPython-derived differential corpora.
- An isolate-based embed API with a C interface tested under ASan.
- Decision records that explain each trade-off.

Most hobby languages have none of these. The weaknesses are of *scope and prioritisation* (breadth chosen over depth on fundamentals), not of skill.

**6. Is it original?**
Mostly no: it's Python with braces plus borrowed operators. The original element is the combination of Python-level semantics, an in-interpreter capability sandbox, and a multi-isolate embedding API. The token-stream-preserving formatter design and the LSP written in the language itself are also distinctive.

**7. Is it competitive?**
Not as a general language. Potentially, in the embedded-scripting niche against Rhai, Rune, Luau, and starlark-rust, once the sandbox can't be crashed and the basics are sound.

**8. The ten biggest weaknesses**
1. `not` works only on bools (B1)
2. Exponential parse time (B2)
3. No recursion limit, and OOM aborts (B3, B8)
4. The generator `__iter__` is rejected (B4)
5. Broken `collections` wrappers, because builtins aren't classes (B6, D3)
6. No statement terminator: silent misparses (D1)
7. `sqlite` without parameter binding (B7)
8. Performance: floats 7× and strings 29× slower than CPython
9. Weak parse diagnostics and no debugger
10. Scope creep into a second, systems-language dialect (D6)

**9. The ten strongest features**
1. The capability sandbox (11/11 probes held)
2. The `embed` and C APIs (isolates, structured errors, ASan-tested)
3. Exact, CPython-identical numerics, including bigints and float formatting
4. A gradual checker with unions and narrowing, and no false positives in my probes
5. The token-preserving, idempotent formatter
6. An LSP written in Blaze: rename, references, cross-module go-to-definition
7. Generators, coroutines, and `match` implemented correctly
8. 8 ms start-up and single-binary bundling
9. A testing culture (golden, CPython-derived, differential, ASan)
10. Recorded engineering rationale that makes the codebase learnable

**10. What is its ceiling?**
With the current architecture, realistically **a robust, CPython-speed or faster, embeddable Python-dialect**: a very good niche product. With an object-shape refactor and a better value representation, perhaps 2–3× CPython. A JIT would be needed to approach Node or Luau. It will not become a systems language without becoming a different language with a different compiler. The WIP already shows this: the freestanding programs aren't runnable Blaze.

**11. Would I recommend using it?**

| Use | Recommendation |
|---|---|
| Experimentation | **Yes** |
| Learning (language implementation) | **Yes.** The codebase and its notes are an excellent case study |
| Learning to program | **No.** Python offers the same syntax with fewer traps and far better resources |
| Small personal projects | **Yes, with caveats** (avoid the B-list) |
| Production | **No** |
| Mission-critical | **No** |

**12. What would I do next if it were my language?**
**Narrow the scope, stop the pivot, and fix the floor.**
1. **Freeze the freestanding and systems track.** Move it to a branch, and remove the WIP examples from `examples/` so `master` is green.
2. **Spend a short, focused sprint on Stage 1.** Most items are small and local. B1, B4, B5, B6, B7, and B3 are each well under a day.
3. **Rebuild the expression parser** (Pratt, or a restructured chumsky grammar) and **make newlines terminate statements**. This is the one foundational redesign worth doing now. It fixes D1, D2, and B19 together and gets harder with every syntax addition.
4. **Make the sandbox uncrashable** (byte budgets, `try_reserve`, parse under the time limit), then **reposition Blaze explicitly as "Python-shaped scripting you can embed and sandbox."** Ship `blaze::embed` on crates.io and a wasm playground.
5. **Add a corpus of *ordinary* Python idioms to the golden tests.** Take a few hundred typical snippets and diff them against CPython, the same way the numeric corpora were built. That process is the project's best tool, and it's currently aimed at the wrong targets.

Only after that: object shapes for performance, subclassable builtins, async I/O, and a real package manager.
