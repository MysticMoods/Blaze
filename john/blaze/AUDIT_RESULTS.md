# Blaze audit — reproducible evidence

Companion to [BLAZE_LANGUAGE_AUDIT.md](BLAZE_LANGUAGE_AUDIT.md). Everything below was run on
2026-11-27. Nothing in `src/`, `tests/`, `lsp/`, or `examples/` was modified. Every
audit artifact lives in [audit_tests/](audit_tests/). That directory is outside
the corpus walkers (`src/`, `tests/`, `lsp/`) and outside CI's `fmt --check` paths,
so it cannot affect the project's own test suite.

> A separate set of files named `BLAZE_LANGUAGE_AUDIT.md`, `AUDIT_RESULTS.md`, and
> `audit_tests/` exists at the **repository root** (`/mnt/Projects/Blaze/`). They
> were written at 17:23–17:28 by a different process while this audit was running.
> They were not read for, or used in, this audit, and they were left untouched.

## Environment

| | |
|---|---|
| Machine | Intel i5-13420H, 12 threads, Linux 7.0.0 (load average ≈ 3 during runs) |
| Toolchain | rustc/cargo 1.98.1, gcc 15.2.0, Python 3.14.4, Node v24.20.0. Go, clang, avr-gcc, and MinGW are **not installed** |
| Code audited | `john/blaze` v1.2.0, HEAD `bf070cb` **plus the uncommitted working tree** (12 files, +3,372/−86 lines, mostly the freestanding C backend) |
| HEAD-only build | `git archive HEAD` into the scratchpad, built separately, used to confirm that each headline bug is in committed code (§9) |

`B` below means `target/release/blaze`. Commands run from `john/blaze/` unless noted.

## 1. Build and existing test suite

```bash
cargo build --release                       # 2m28s, clean, no warnings
cargo test --workspace --no-fail-fast
```

| Test binary | Result |
|---|---|
| unit tests (`src/lib.rs`) | 280 passed |
| `tests/c_backend.rs` | 3 passed |
| `tests/cli.rs` | 31 passed |
| `tests/embed.rs` | 9 passed |
| **`tests/examples.rs`** | **1 FAILED** |
| `tests/golden.rs` | 4 passed (golden cases take 114 s in a debug build) |
| `tests/lsp.rs` | 10 passed |
| `tests/sandbox.rs` | 9 passed |
| `tests/vscode_client.rs` | 1 passed |
| `capi` (`c_api.rs`, `header.rs`) | 2 passed |
| doctests | 2 passed |
| **Total** | **351 passed, 1 failed** |

The failure comes from the uncommitted examples. They have no `.out` file and crash in the VM:

```
arduino_blink.bl: no .../examples/arduino_blink.out committed
hello_kernel.bl: NameError: Var export not found      (line 16, @section(".text.boot"))
web_counter.bl:  NameError: Var wasm_export not found  (line 9)
```

Note that without `--no-fail-fast`, cargo stops at this binary, so `golden`, `lsp`,
`sandbox`, and the C API tests never run.

## 2. Phase 5 programs (written in Blaze)

| File | Command | Result |
|---|---|---|
| `basics/t1_basics.bl` | `B run audit_tests/basics/t1_basics.bl` | ✅ All correct. Repr uses `"` where CPython uses `'` |
| `basics/t2_math.bl` (+ `t2_math.py`) | diffed against `python3 t2_math.py` | ✅ **Identical to CPython** except `true`/`True` spelling (factorial(100), fib(200), bigints, gcd, sorts, bsearch, matmul, `math.*`, `divmod`, `pow(3,200,7)`, bit ops, inf/nan) |
| `basics/t3_logic.bl` | `printf 'alice, 93\n…\nend\n' \| B run …` | ✅ Validation, typed `catch`, `match`, f-string specs all correct. ❌ **With no `end` line, the program never terminates**: `input()` at EOF returns `""` forever |
| `data_structures/t4_structures.bl` | `B run …` | ✅ after 3 workarounds (marked `WORKAROUND` in the file): (1) `not self.items` → `len(...) == 0`; (2) a generator `__iter__` wrapped in `iter(...)`; (3) `dict(defaultdict)` → `.to_dict()` |
| `project/main.bl` (+ `models.bl`, `storage.bl`, `util.bl`) | `cd audit_tests/project && B run main.bl` | ✅ after removing `import util as u` (does not parse). Cross-module inheritance, `super`, `@staticmethod`, module globals, JSON round-trip all work |
| `realworld/json_parser.bl` | `time B run …` | ✅ Correct on every valid and invalid document. ❌ **11.5 s** for a 121 KB document, caused by O(n) string indexing |
| `realworld/http_server.bl` | `B run … 18555 5 &` then `curl` ×5 | ✅ 200/404 routing and a JSON stats endpoint work. Single-threaded and blocking |
| `realworld/search.bl` | `B run … ../src 'fn [a-z_]+_iterator' rs` | ✅ 5 matches, same as `grep -rnE`. 0.11 s |
| `realworld/sqlite_db.bl` | `B run …` | ❌ `RuntimeError: Wrong number of parameters passed to query. Got 0, needed 2`: there is no parameter binding |
| `realworld/threads_parallel.bl` | `B run …` | ✅ 3.3× speedup on 4 workers, **but only after** moving `import thread` inside the worker (see `threads_toplevel_import_hang.bl`, which hangs) |

## 3. Phase 6 adversarial suite

```bash
cd audit_tests && python3 run_breaking.py      # 118 programs, 10 s timeout, 4 GB RLIMIT_AS
```

Full output: [audit_tests/breaking/results.txt](audit_tests/breaking/results.txt).
Outcomes: **56 ok, 56 controlled error, 2 SIGABRT, 2 Rust panic, 2 timeout**.

### Uncontrolled failures

| Case | Outcome | Evidence |
|---|---|---|
| `infinite_recursion` (`def f() { return f() }`) | SIGABRT after 6 s | `memory allocation of 6979321856 bytes failed`. With no memory cap, it reached **7.5 GB RSS in 60 s** and was still growing |
| `long_expression_100k_terms` (`1 + 1 + … ×100k`) | SIGABRT | `thread '<unknown>' has overflowed its stack / fatal runtime error: stack overflow, aborting` |
| `nested_lists_5000` | Rust panic | `stacker … mmap failed to allocate stack: Cannot allocate memory` (with no memory cap it runs away instead) |
| `nested_parens_20000` | Rust panic | same as above |
| `nested_parens_2000` | timeout | Parse time is exponential (below) |
| `infinite_loop_timeout` | timeout | Expected. There is no limit on the command line, by design |

### Parse time grows exponentially with nesting depth

```bash
python3 -c "print('print(' + '('*14 + '1' + ')'*14 + ')')" > p.bl; time B run p.bl
```

| depth | `print((…1…))` HEAD | same, WIP | `x = (…1…)` | `f(f(…1…))` | `[[…1…]]` | `{"a": {…}}` |
|---|---|---|---|---|---|---|
| 8 | 0.16 s | 0.15 s | 0.03 s | 0.22 s | 0.04 s | 0.10 s |
| 10 | 0.53 s | 0.56 s | 0.09 s | 0.79 s | 0.18 s | 0.35 s |
| 12 | 2.46 s | 2.49 s | 0.41 s | 2.34 s | 0.34 s | 0.79 s |
| 14 | 10.17 s | 11.02 s | 1.48 s | — | — | — |
| 15 | — | 21.5 s | — | — | — | — |
| 20 | — | >60 s | — | — | — | — |

That is about ×1.8–2.0 per level, and it is present in committed HEAD. Ordinary files are fine:
`lsp/server.bl` (381 lines) checks in 0.08 s.

### Controlled but wrong or poor (selected)

| Case | Observed | Python / expected |
|---|---|---|
| `not []`, `not 0`, `not ""`, `not nil`, … (13 types) | `RuntimeError: Type mismatch in Not` | a bool |
| `context_manager`: `__exit__(self, a, b, c)` | `TypeError: Missing argument a to Cm.__exit__` | called with 3 args |
| `__exit__(self, *a)` returning `true` | `a == ()`. The exception is **not** suppressed | 3 args; suppression |
| `lambda a, b=2: a * b` | parse error | works |
| `.5`, `5.` | parse error | floats |
| `pass` | `NameError: Var pass not found` (at runtime) | no-op |
| `NotImplementedError`, `EOFError`, `UnicodeDecodeError` | `NameError` | built-ins |
| `def f(a, a)` | accepted. Fails only when called | SyntaxError |
| `x = 1` / `-1` / `print(x)` | prints **0** (one statement, `x = 1 - 1`) | 1 |
| `c = a b` | `c = a`, then `b` as a statement (a warning only) | SyntaxError |
| `len("abc", 99)` | `3` (extra argument ignored) | TypeError |
| `[10, 20][true]` | TypeError | `20` |
| a keyword argument to a plain native builtin (`abs(x=1)`) | `RuntimeError: Builtin functi…` | TypeError |
| `(1, 2)[0] = 3` | message renders the tuple as `([1, 2])` | |
| `"%d" % "x"` | `RuntimeError` | TypeError |
| `class MyList extends list` | `RuntimeError: Base class 'list' … is a type, not a class` | allowed |
| `from enum import Enum; class Color extends Enum { RED = 1 }` | `Color.RED` is the int `1` | Enum member |
| `thread.join(h)` | always `nil` | (Python's `Thread.join` also returns None; noted as a design limit) |
| `recursive_repr` (`__repr__` calls `repr(self)`) | prints `<object A>` silently | RecursionError |
| `café = 3` | parse error | allowed |

### Collections (`breaking/defaultdict_for.bl`, `breaking/defaultdict_hang.bl`)

```
false 1                                                  # isinstance(defaultdict(int), dict) is false
iterated 6 times over a 1-key defaultdict; len now 7     # `for k in g` never ends, and inserts 0,1,2,...
false [0, 0]                                             # sorted(Counter("aab")) -> [0, 0]  (should be ["a","b"])
Error: list() requires an iterable: key not found: 0     # list(OrderedDict)
```

`dict(defaultdict(list))` never returns (timeout 124).

### Traceback attribution across modules (`breaking/circular/`)

```
  File "main.bl", line 1, in <module cyc_b>      <- this frame is in cyc_a.bl, and it quotes main.bl's text
    import cyc_a
  File "main.bl", in <module cyc_a>
RuntimeError: Circular import: cyc_a -> cyc_b -> cyc_a
```

Also: `t4_structures.bl` reported the `LinkedList.__str__` frame at line 135, which is the caller's line, not 63.

## 4. Phase 7 diagnostics (`audit_tests/diagnostics/`)

| File | Output |
|---|---|
| `syntax1.bl` (missing `}`) | `Parse error at syntax1.bl:5:1 / unexpected end of input`. No expected token, no pointer to the open brace |
| `syntax2.bl` (missing `]` on line 1) | `Parse error at 1:3 / unexpected Assign`. **The location is wrong** |
| `missing_comma.bl` (`[1, 2 3]`) | `1:4 unexpected Assign`. Same misleading location |
| `syntax3.bl` (`print(i))`) | `2:13 unexpected RightParen`. Good |
| `import util as u` | `unexpected KwAs`. Internal token name |
| `runtime_deep.bl` | A full 3-frame traceback, each frame with its source line, ending `ValueError: insufficient funds: 5 < 50`. Good |
| `checker_warnings.bl` | `'Point' has no member 'z'. Did you mean 'x'?`, `'n' is declared int but assigned str`, `dist takes 1 argument(s) but 2 given`, `'lenght' is not defined`. Good, but the column is always `:1` |
| `typecheck_probe.bl` | 9/9 expected warnings and 0 false positives. One garbled message: `k takes 1 to 0 argument(s) but 1 given` |
| `B check --advisory typecheck_probe.bl` | `✅ passed Advisory check`. **It prints none of the 8 warnings `run` prints** |
| `B check s.bl` (an unannotated function) | **fails** by default: "uses dynamic type 'any', which is forbidden in strict/freestanding mode" |
| `blaze test` with a failing assert | `File "<unknown>", in <main> / AssertionError: math broke`. No file or line |

## 5. Phase 8 benchmarks

### 5a. The project's own harness

```bash
python3 bench/run.py target/release/blaze --runs 5
```
```
start-up: blaze 7.3ms, cpython 48.1ms
benchmark      blaze   cpython   total    work
dicts          389ms     131ms   2.98x   4.63x
fib             77ms      80ms   0.96x   2.17x
forsum         255ms     209ms   1.22x   1.54x
lists          203ms     107ms   1.91x   3.35x
loop           659ms     618ms   1.07x   1.14x
objects        306ms     135ms   2.27x   3.45x
strings        327ms     104ms   3.16x   5.76x
geomean                          1.75x   2.75x   (blaze time / cpython time; below 1 is faster)
```

### 5b. Cross-language (`audit_tests/bench/xbench.py`)

```bash
cd audit_tests/bench && for c in *.c; do gcc -O2 -o ${c%.c}.cbin $c; done
python3 xbench.py --runs 5
```

Best of 5 runs by CPU time. Each cell is **wall ms / CPU ms / peak RSS**. Every
language's output was compared, and all agreed on every benchmark.

| bench | Blaze | CPython 3.14 | Node 24 | C -O2 |
|---|---|---|---|---|
| empty (start-up) | 9 / 8 / 9.7 MB | 48 / 48 / 11.7 MB | 49 / 47 / 41.7 MB | 3 / 2 / 9.7 MB |
| fib(30) | 262 / 261 / 9.7 MB | 180 / 179 / 11.7 MB | 63 / 66 / 48.8 MB | 5 / 5 |
| loop 10M | 1763 / 1761 / 9.7 MB | 1754 / 1749 / 11.8 MB | 280 / 286 / 50.7 MB | 77 / 76 |
| calls 3M | 405 / 405 / 9.7 MB | 258 / 257 / 11.8 MB | 53 / 60 / 51 MB | 6 / 6 |
| mandel 200² | **2229 / 2224** / 9.7 MB | 314 / 313 / 11.9 MB | 62 / 69 / 50 MB | 13 / 13 |
| sort 500k | 514 / 513 / 72.8 MB | 474 / 473 / 36.7 MB | 356 / 373 / 75 MB | 141 / 140 |
| dicts 300k | 722 / 721 / 53.3 MB | 286 / 286 / 40.2 MB | 183 / 197 / 86 MB | – |
| strings 300k | 474 / 468 / 57.6 MB | 185 / 185 / 48.4 MB | 287 / 349 / 122 MB | – |
| objects 300k | 794 / 793 / **129.3 MB** | 228 / 227 / 60.1 MB | 154 / 233 / 104 MB | – |
| scan (100k-char `s[i]`) | **1422 / 1421** / 9.7 MB | 50 / 49 / 11.9 MB | 49 / 51 / 44 MB | – |

CPU-time ratio, Blaze ÷ other:

| | ÷CPython | ÷Node | ÷C |
|---|---|---|---|
| fib | 1.45× | 4.0× | 53× |
| loop | 1.01× | 6.2× | 23× |
| calls | 1.57× | 6.8× | 69× |
| mandel | **7.10×** | 32× | 173× |
| sort | 1.09× | 1.4× | 4× |
| dicts | 2.52× | 3.7× | |
| strings | 2.54× | 1.3× | |
| objects | 3.49× | 3.4× | |
| scan | **28.9×** | 28× | |

### 5c. Scaling probes

String indexing (`bench/str_index_scaling.bl`; doubling n quadruples the time, so it is O(n²)):

```
10000 0.036s   20000 0.124s   40000 0.449s   80000 1.475s      (ASCII)
10000 0.063s   20000 0.147s   40000 0.684s                     ("é")
```

`bench/concat_scaling.bl` (`s += "a"` at module level), compared against CPython:

```
n=100k  blaze 0.54s  cpython 0.24s
n=200k  blaze 2.64s  cpython 1.72s
n=400k  blaze 11.6s  cpython 9.05s      <- both quadratic in this form; parity
append / slicing / split all scale linearly.
```

### 5d. C backend (`audit_tests/bench/cback/`)

```bash
B compile exe fib.bl      # refused: "conditional expression"
B compile exe mandel.bl   # refused: operator `and`, compound assignment ×2
B compile exe loop.bl     # on Linux, `exe` means a Windows .exe: "No MinGW cross-compiler found"
B compile host fib_while.bl / loop.bl / calls.bl     # 0.15–0.19 s each, OK
```

| program | VM | native (`compile host`) |
|---|---|---|
| fib(30) | 261 ms / 9.7 MB | 120 ms / 2.1 MB |
| loop 10M | 1761 ms / 9.7 MB | 960 ms / **314 MB** |
| calls 3M | 405 ms / 9.7 MB | 240 ms / 95 MB |

`loop.c:382` shows why: `val_range(val_int(10000000))` materialises a list of 10M boxed `Value`s.

## 6. Phase 9 security

### 6a. Command line (`audit_tests/security/`)

| Probe | Result |
|---|---|
| `sqlite_injection.bl` | Binding parameters are **ignored** (`stdlib.rs:3054–3077` always passes `[]`). The `' OR '1'='1` payload returned every row. Stacked statements: only the first ran. Row dicts come back with **random column order** |
| `ffi_segfault.bl` | `ffi.call(libc, "strlen", ["int"], "int", 1)` → **SIGSEGV (exit 139)**. `getenv` returning NULL with ret `"string"` → `"\"\""` (a two-character string with quotes), from `ffi.rs:111` |
| `process_shell.bl` | `process.run("echo hi; echo injected")` fails (no shell is used, so there is no injection). Good |
| `bpm.rs:15–57` (read, not run: it would fetch from the network) | Accepts `http://`. No checksum, signature, lockfile, or version pin; always `main` branch. `validate_capabilities`/`parse_manifest` have no caller outside `bpm.rs` |

### 6b. Embedding sandbox (`audit_tests/security/embed_probe/`)

An adversarial host built against `blaze::embed` (its own `[workspace]`, so it is separate from the project):

```bash
cd audit_tests/security/embed_probe
CARGO_TARGET_DIR=<scratch> cargo build --release
ulimit -v 8388608; <scratch>/release/embed_probe            # all probes
<scratch>/release/embed_probe "giant list"                  # one probe by name
```

Engine: no capabilities; limits 2 s, 50M steps, depth 500, 100k heap objects. Full log:
[audit_tests/security/embed_probe_results.txt](audit_tests/security/embed_probe_results.txt).

| Probe | Result |
|---|---|
| fs read/write, `open`, import from disk, net, process, ffi, thread, env, stdin, sqlite | all `PermissionError` ✅ (`/tmp/claude-1000/pwned.txt` was never created) |
| `sys.exit(7)` | `SystemExit` raised to the host, which survives ✅ |
| `while true {}` | `TimeoutError: ran more than 50000000 steps` in 0.45 s ✅ |
| infinite recursion, also wrapped in `try/catch` | `RecursionError: call depth exceeded 500`. Cannot be caught ✅ |
| `while true { xs.append([1]) }` | `MemoryError: more than 100000 live objects` ✅ |
| `time.sleep(100)` | refused up front ✅ |
| `{i: i for i in range(50000000)}` | stopped by the time limit ✅ |
| `"x" * 1500000000` | refused by the repetition cap ✅ |
| **`"ab" * 300000000`** | **allowed** (600 MB string). The heap limit counts objects, not bytes |
| **`[0] * 400000000`** | **host process aborted**: `memory allocation of 12800000000 bytes failed` (exit 134) |
| **`struct.pack("1000000000x")`** | **host process aborted**: `memory allocation of 12884901888 bytes failed` |
| **18 nested parens in the source** | **25.8 s** against a 2 s time limit, because parsing is outside every limit |
| `2 ** 300000000` | allowed (0.03 s, ~37 MB) |
| `regex (a+)+$` on 50k chars | linear, instant ✅ |

### 6c. Dependency advisories

`cargo audit` is not installed, and it was not installed for this audit. Versions in
`Cargo.lock`: ring 0.17.14, rustls 0.23.41, ureq 3.3.0, rusqlite 0.31.0 (bundled SQLite via
libsqlite3-sys 0.28.0), chumsky 0.9.3, logos 0.13.0, libloading 0.8.9, stacker 0.1.24.
**No advisory check was performed.** Run `cargo install cargo-audit && cargo audit` to close this.

## 7. Phase 11 tooling (scratch directory)

| Tool | Result |
|---|---|
| REPL | Multi-line `def`, echo of expression results, `_`, and recovery after `1 / 0` all work |
| `blaze new myapp` | Creates `main.bl` and `blaze.json` (with `capabilities`, which nothing reads). Runs |
| `blaze fmt --check` / `fmt` | Exit 1 when changes are needed. Rewrites correctly and keeps comments |
| `blaze test` | Counts pass/fail and exits 1, but the failing frame says `File "<unknown>"` |
| `blaze compile bundle app.bl` | A 15.7 MB self-contained binary. `./app --x 1` gets `["--x", "1"]` |
| `blaze compile avr-arduino / x86_64-kernel / wasm32` | Writes C, then exits 1 because no toolchain is installed. The emitted C compiles with `gcc -ffreestanding -nostdlib -c` for all three. **Never run on hardware or QEMU** |
| `blaze check --freestanding hello_kernel.bl` | passes. The same file fails under `blaze run` (`NameError`) |

## 8. Implementation measurements

```bash
wc -l src/*.rs src/bl/*.bl lsp/*.bl capi/src/*.rs     # 48,090 lines total
grep -c 'Result<Value, String>\|Result<(), String>' src/*.rs   # 157 stringly-typed error signatures
```

* `vm.rs` is 8,538 lines, and `VM::run_until` alone is about 2,055 lines (1873–3928).
* `unsafe` appears in `ffi.rs` (7), `idle.rs` (9), `capi/src/lib.rs` (38), and 1–6 times elsewhere. The parser hits are the word `unsafe` as a token.
* `unreachable!`/`panic!` sites: 51. `.unwrap()`: 187.
* Error kinds are recovered from message text with `message.split_once(": ")` (`vm.rs:7028`).
* Git history: 84 commits, 2026-07-31 → 2026-11-22.

## 9. Headline bugs reproduced on committed HEAD

Run against a build of pristine `bf070cb` (`git archive HEAD`), so none of these comes from the WIP:

```
not:              RuntimeError: Type mismatch in Not
gen __iter__:     A.__iter__ must return an iterator, got generator
input EOF:        got2 ""            (returns "" instead of raising)
defaultdict:      iterated 6 times over a 1-key defaultdict / sorted(Counter("aab")) -> [0, 0]
sqlite params:    Wrong number of parameters passed to query. Got 0, needed 1
scan bench:       2.00s (vs 0.05s CPython)
infinite recursion: memory allocation of 6979321856 bytes failed
import as:        unexpected KwAs
__exit__ args:    TypeError: Missing argument t to Cm.__exit__
```

## 10. Not tested, and why

* **macOS and Windows**: no such host was available. CI covers them, but CI was not run.
* **IDLE / tkinter**: Windows-only, and this is a Linux host.
* **Freestanding targets on real hardware or QEMU**: no avr-gcc, clang, or x86_64-elf-gcc is installed.
* **Go and C++ comparisons**: Go is not installed. C++ was judged redundant with C.
* **`blaze install`**: it fetches from the network, so it was assessed by reading `bpm.rs` only.
* **Dependency CVE scan**: covered in §6c.
