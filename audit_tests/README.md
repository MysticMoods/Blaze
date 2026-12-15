# audit_tests

Programs and harnesses from the 2026-11-27 audit. The findings are in
[../BLAZE_LANGUAGE_AUDIT.md](../BLAZE_LANGUAGE_AUDIT.md), and the commands and raw
outputs are in [../AUDIT_RESULTS.md](../AUDIT_RESULTS.md). This directory is outside
every corpus walker and outside CI's `fmt --check`, so the deliberately broken files
here cannot affect `cargo test`.

| Path | What |
|---|---|
| `basics/` | Tests 1–3: basics; maths, with a CPython twin (`t2_math.py`) to diff against; input-driven logic |
| `data_structures/` | Test 4: stack, queue, linked list, open-addressing hash map, BST, stdlib collections |
| `project/` | Test 5: a multi-module task manager (`cd project && blaze run main.bl`) |
| `realworld/` | Test 6: a JSON parser in Blaze, a raw-TCP HTTP server, recursive grep, SQLite, thread parallelism |
| `breaking/cases/` | 118 adversarial programs. Run with `python3 run_breaking.py`; output in `breaking/results.txt` |
| `breaking/*.bl`, `breaking/circular/` | Minimal reproductions of individual bugs |
| `diagnostics/` | Error-message quality probes and the type-checker precision probe |
| `bench/` | Cross-language benchmarks (`.bl`/`.py`/`.js`/`.c`) and `xbench.py`; `cback/` for the C backend |
| `security/` | SQL injection, FFI segfault, process probes; `embed_probe/`, a hostile Rust host for the sandbox |

The C sources here are matched by the repository's `*.c` ignore rule. Rebuild the
benchmark binaries with `cd bench && for c in *.c; do gcc -O2 -o ${c%.c}.cbin $c; done`.
