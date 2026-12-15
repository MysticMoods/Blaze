# Blaze Language Audit — Reproducible Results & Evidence

**Audit Date:** 2026-11-27  
**Repository:** `/mnt/Projects/Blaze` (`john/blaze`, version `1.2.0`, HEAD `bf070cb` with uncommitted working-tree changes)  
**Environment:** Linux x86_64, `rustc 1.98.1`, `cargo 1.98.1`, `Python 3.14.4`, `Node.js v24.20.0`, `gcc 15.2.0`

---

## 1. Existing Test Suite Results

### 1.1 `cargo test --no-fail-fast` (in `/mnt/Projects/Blaze/john/blaze`)

| Target | Passed | Failed | Ignored | Duration | Notes |
|---|---:|---:|---:|---:|---|
| `unittests src/lib.rs` | 280 | 0 | 0 | 118.19s | Includes `names::tests::the_repository_corpus_has_no_undefined_names_or_pointless_statements` (>60s in debug) |
| `unittests src/main.rs` | 0 | 0 | 0 | 0.00s | — |
| `unittests src/bin/blazew.rs` | 0 | 0 | 0 | 0.00s | — |
| `tests/c_backend.rs` | 3 | 0 | 0 | 0.66s | — |
| `tests/cli.rs` | 31 | 0 | 0 | 0.91s | — |
| `tests/embed.rs` | 9 | 0 | 0 | 0.44s | — |
| `tests/examples.rs` | 0 | **1** | 0 | 4.54s | **FAILED**: `arduino_blink.bl` has no `.out`; `hello_kernel.bl` fails with `NameError: Var export not found`; `web_counter.bl` fails with `NameError: Var wasm_export not found` |
| `tests/golden.rs` | 4 | 0 | 0 | 118.25s | — |
| `tests/lsp.rs` | 10 | 0 | 0 | 4.12s | — |
| `tests/sandbox.rs` | 9 | 0 | 0 | 0.60s | — |
| `tests/vscode_client.rs` | 1 | 0 | 0 | 4.73s | — |
| `Doc-tests blaze` | 2 | 0 | 0 | 0.82s | — |
| **Total** | **349** | **1** | **0** | — | — |

### 1.2 `blaze test` (Host-OS Integration Suite)

Command: `cd /mnt/Projects/Blaze/john/blaze && ./target/debug/blaze test`  
Result: **8 passed, 0 failed**:
- `tests/test_net_binary.bl` — PASSED
- `tests/test_fs.bl` — PASSED
- `tests/test_process.bl` — PASSED
- `tests/test_collections.bl` — PASSED
- `tests/test_ffi.bl` — PASSED
- `tests/test_exceptions.bl` — PASSED
- `tests/test_compile.bl` — PASSED
- `tests/test_math.bl` — PASSED

### 1.3 Formatter Check on Stdlib

Command: `cd /mnt/Projects/Blaze/john/blaze && ./target/release/blaze fmt --check src/bl/*.bl`  
Result: `0 files would be reformatted, 23 already formatted.` (Exit code 0)

---

## 2. Custom Audit Test Programs (`audit_tests/`)

All 6 functional test programs ran cleanly with `./target/debug/blaze run` (exit code 0):

1. [01_basics.bl](file:///mnt/Projects/Blaze/audit_tests/01_basics.bl): Arithmetic (`+`, `-`, `*`, `/`, `//`, `%`, `**`), f-strings, `for`/`elif`/`else`, `while` with `break`/`continue`, ternary expression. **PASS**.
2. [02_math.bl](file:///mnt/Projects/Blaze/audit_tests/02_math.bl): `factorial(25)` (`15511210043330985984000000` via automatic `BigInt` promotion), `fib(30)` (`832040`), `primes<50`, `gcd(1071, 462)` (`21`), `quicksort`, `binary_search`, `matmul`. **PASS**.
3. [03_complex_logic.bl](file:///mnt/Projects/Blaze/audit_tests/03_complex_logic.bl): Custom `ValidationError extends Exception`, record parsing, typed `catch e (ValidationError)` + fallback `catch e`, structured summary. **PASS**.
4. [04_data_structures.bl](file:///mnt/Projects/Blaze/audit_tests/04_data_structures.bl): `Stack`, two-stack `Queue`, `LinkedList`, `HashMap`, and `BST` (with nested recursive `walk` closure). **PASS**.
5. [05_multifile/main.bl](file:///mnt/Projects/Blaze/audit_tests/05_multifile/main.bl): Multi-file imports (`errors.bl`, `models.bl`, `storage.bl`), cross-module exception catching (`catch e (errors.TaskError)`). **PASS**.
6. [06_real_world_json_parser.bl](file:///mnt/Projects/Blaze/audit_tests/06_real_world_json_parser.bl): Pure-Blaze recursive-descent JSON parser handling objects, arrays, strings, escapes, ints, floats, booleans, `null`, and error reporting. **PASS**.

---

## 3. Edge Cases & Break Tests (`audit_tests/edge_cases/`)

| Test File | Outcome | Observed Behavior |
|---|---|---|
| `empty.bl` | PASS (exit 0) | Runs silently, no error. |
| `empty_fn.bl` | PASS (exit 0) | Empty `def`, `class`, `if`, `for` all valid; `empty_fn()` returns `nil`. |
| `deep_recursion.bl` | **CRITICAL FAIL (OOM risk)** | `def rec(n) { return rec(n + 1) }` has **no default recursion depth limit** in CLI `blaze run`. Consumed **3.77 GB RSS / 4.61 GB virtual** in 20s before manual termination. |
| `div_zero_overflow.bl` | PASS (exit 0) | `1/0`, `1//0`, `1%0`, `0.0/0.0` all throw catchable division/modulo by zero errors. `i64::MAX + 1` and `-i64::MIN` promote cleanly to `BigInt`. `1e308 * 10` yields `inf`. |
| `unicode_escapes.bl` | **FAIL (exit 1)** | Non-ASCII identifier `café = 42` rejected by lexer: `Invalid input ... unrecognized "é"`. |
| `unicode_strings.bl` | PASS (exit 0) | `len("héllo 🔥 世界") == 10` (char count), `s[6] == "🔥"`, `.encode()` produces 18 UTF-8 bytes, `.decode()` round-trips. |
| `precedence_assoc.bl` | PASS (exit 0) | `2**3**2 == 512`, `-2**2 == -4`, `1 < 2 < 3 == true`, `1 < 3 < 2 == false`, `1 | 2 & 3 == 3`, `not false == true`. |
| `scope_shadowing.bl` | **FAIL (exit 1)** | Shadowing `len = 100` does not break `xs.count(2)`. **HOWEVER**, closure `inc()` doing `n += 1` without `nonlocal` treats `n` as an uninitialized local (`nil`) and crashes with `TypeError: Cannot apply '+' to nil and 1`. |
| `circular_a.bl` | PASS (exit 1) | Cleanly detected: `RuntimeError: Circular import: circular_b -> circular_a -> circular_b`. |
| `missing_import.bl` | PASS (exit 1) | Clean `NameError` with search paths explained. |
| `syntax_errors.bl` | PASS (exit 1) | Lexer catches `$` at `2:8` with source line before parser runs. |
| `bounds_indexing.bl` | PASS (exit 0) | Out-of-bounds list/string indices, `xs[::0]`, and unhashable dict keys `{[1,2]: 3}` all throw catchable errors. |
| `large_input_string.bl` | PASS (exit 0) | `"a" * 1000000` and `list(range(100000))` succeed cleanly. |
| `arity_args.bl` | PASS (exit 0) | Typechecker warns on static arity mismatch; runtime catches missing args, too many args, unknown kwargs, and duplicate kwargs. |

---

## 4. C Backend & Typechecker CLI Tests

- `./target/release/blaze check --strict audit_tests/02_math.bl`: Exits 1 with 10 clear line:col errors rejecting unannotated `any` parameters.
- `./target/release/blaze compile host audit_tests/01_basics.bl`: Exits 1, refusing 8 unsupported constructs (`//`, `**`, `str(...)` from f-strings, 2-arg `range`, `+=`, conditional expression).
- `./target/release/blaze compile c john/blaze/examples/hello_kernel.bl`: Exits 1 (Hosted mode rejects `struct`, `enum`, `@section`, `@export`, property access).
- `./target/release/blaze compile x86_64-kernel john/blaze/examples/hello_kernel.bl`: Emits valid freestanding C11 (`hello_kernel.c`, 42 lines, `__attribute__((packed))`, `__attribute__((section(".text.boot")))`, `volatile`, `__asm__ volatile`), then exits 1 because `x86_64-elf-gcc` / `clang` is not installed on this host.

---

## 5. Performance Benchmarks

### 5.1 Built-in Benchmark Suite (`bench/run.py`, best of 3 runs, Release build)

Command: `cd /mnt/Projects/Blaze/john/blaze && python3 bench/run.py ./target/release/blaze --runs 3`  
Startup: Blaze **6.6 ms**, CPython 3.14.4 **52.9 ms**

| Benchmark | Blaze (ms) | CPython 3.14 (ms) | Total Ratio | Work Ratio (minus startup) |
|---|---:|---:|---:|---:|
| `dicts` | 383 | 199 | 1.92x | 2.57x |
| `fib` | 130 | 93 | 1.40x | 3.09x |
| `forsum` | 270 | 173 | 1.56x | 2.19x |
| `lists` | 169 | 102 | 1.66x | 3.31x |
| `loop` | 630 | 590 | 1.07x | 1.16x |
| `objects` | 286 | 126 | 2.27x | 3.83x |
| `strings` | 318 | 103 | 3.11x | 6.29x |
| **Geomean** | — | — | **1.76x** | **2.87x** |

### 5.2 Multi-Language Benchmark Suite (`audit_tests/bench/benchmark_suite.py`, best of 3 runs)

Command: `python3 /mnt/Projects/Blaze/audit_tests/bench/benchmark_suite.py`

| Benchmark | Blaze (ms) | Python 3.14 (ms) | Node v24.20 (ms) | C `gcc -O3` (ms) | Blaze Peak RSS | Python Peak RSS |
|---|---:|---:|---:|---:|---:|---:|
| `startup` | **8.8** | 76.6 | 62.5 | 4.9 | **8,644 KB** | 12,192 KB |
| `fib32` | 797.9 | 459.9 | 100.9 | 10.0 | **8,716 KB** | 12,096 KB |
| `loop10m` | **454.7** | 748.5 | 75.3 | 2.8 | **8,696 KB** | 12,160 KB |
| `strings50k` | **27.7** | 50.7 | 58.8 | N/A | **11,988 KB** | 12,796 KB |
| `dict100k` | 107.7 | 76.9 | 78.8 | N/A | **20,152 KB** | 25,276 KB |
