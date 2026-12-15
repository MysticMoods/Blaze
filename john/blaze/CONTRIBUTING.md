# Contributing to Blaze

Contributions to the Blaze compiler, standard library, textbook, and tooling are welcome!

## Prerequisites

- **Rust** (`stable` toolchain via `rustup`, with `clippy` and `rustfmt`)
- **C Compiler (`gcc` or `clang`)**: Required for `--target native`, ASan/LSan verification, and default `sqlite`/`http` crate features
- **Python 3.10+ & Node.js 20+**: Used for benchmark harnesses, book example verification, WASM32 tests, and `vscode-blaze` tests

## Building from Source

```bash
cd john/blaze
cargo build --release
cargo install --path .
```

To build without the bundled SQLite or HTTP client C dependencies:

```bash
cargo build --no-default-features
```

## Running Tests & Verification Gates

Run the full verification suite before opening a pull request:

```bash
cd john/blaze

# 1. Rust lints (must pass with zero warnings)
cargo clippy --tests -- -D warnings

# 2. Full Rust unit & integration test suite (VM, C backend, LSP, WASM32, telemetry soak)
cargo test --workspace

# 3. Blaze language test suite
BLAZE_PATH="$PWD/stdlib" blaze test

# 4. Book example verifier (all fenced VM, native, wasm32, and rp2040 examples)
BLAZE_PATH="$PWD/stdlib" python3 tools/verify_book_examples.py

# 5. Control Deck 3-target end-to-end test (RP2040 UF2, WASM32, Native AOT + ASan)
python3 apps/control_deck/test_e2e.py
```

## Memory Safety (ASan / LSan) Checks

When modifying `src/codegen.rs`, `src/c_shims.rs`, or `stdlib/*.bl`, verify zero reference-counting leaks under AddressSanitizer & LeakSanitizer:

```bash
BLAZE_PATH="$PWD/stdlib" blaze compile tests/stdlib_core10/test_csv.bl
gcc -O1 -g -fsanitize=address,leak tests/stdlib_core10/test_csv.c -lm -o /tmp/test_csv_asan
/tmp/test_csv_asan
```

## Code Formatting

Format Rust changes with `cargo fmt` and Blaze source files with:

```bash
blaze fmt --check tests src lsp examples apps
```
