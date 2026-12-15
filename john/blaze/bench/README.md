# Blaze Benchmarks

Reproducible benchmark suites comparing the Blaze Bytecode VM, Native AOT (`--target native` / `# @strict`), C (`gcc -O3`), Rust (`rustc -O`), and Python 3.

## Suites

- **[v150_suite.py](v150_suite.py)**: Cross-language `v1.5.0` benchmark suite measuring median wall-clock time and Peak RSS (`/usr/bin/time -v`) across 5 runs (after 1 warm-up) for:
  - `fib(35)` recursion (`# @strict`)
  - Sieve of Eratosthenes 1M (`# @strict` typed slice `[]u8`)
  - 10,000-row RFC 4180 CSV parsing + SHA-256 digests (`csv` + `hash`)
  - Native `aio` loopback async HTTP throughput (`2,000` requests @ concurrency `32`) vs Python `asyncio`
- **[phase6_suite.py](phase6_suite.py)**: Phase 6 W1–W5 regression benchmark & WASM32 memory growth gate (`--check`).
- **[run.py](run.py)**: Micro-benchmark harness (`loop`, `lists`, `dicts`, `forsum`, `fib`, `strings`, `objects`) comparing the Blaze bytecode VM against CPython 3.

## Running Benchmarks

```bash
cd /mnt/Projects/Blaze/john/blaze
cargo build --release

# Full v1.5.0 multi-language suite
python3 bench/v150_suite.py --runs 5

# Phase 6 regression gate
python3 bench/phase6_suite.py --check

# VM vs CPython micro-benchmarks
python3 bench/run.py
```
