# Blaze (`v1.5.0`)

[![CI](https://github.com/MysticMoods/Blaze/actions/workflows/ci.yml/badge.svg)](https://github.com/MysticMoods/Blaze/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Version: 1.5.0](https://img.shields.io/badge/version-1.5.0-22d3ee.svg)](CHANGELOG.md)

**One Python-inspired language. Four execution targets.**
Write expressive brace-delimited code and execute it via the **bytecode VM**, compile `# @strict` / hosted code to **zero-leak Native AOT C**, target **WASM32 browser modules**, or emit **bare-metal ARMv6-M `.uf2` firmware for Raspberry Pi Pico (RP2040)** with zero external embedded SDKs required.

---

## Quick Start

### One-Line Install (Linux, macOS & Windows)

Installs `blaze`, `blazew`, and Core 10 `stdlib/` into `~/.blaze/` with SHA-256 verification and automatic module resolution (no manual `BLAZE_PATH` required):

```bash
# Linux / macOS
curl -fsSL https://raw.githubusercontent.com/MysticMoods/Blaze/master/installer/install.sh | bash

# Windows (PowerShell)
irm https://raw.githubusercontent.com/MysticMoods/Blaze/master/installer/install.ps1 | iex
```

Flags: `--minimal`, `--full`, `--with-native`, `--with-editor`, `--with-book`, or `--local-dist <dir>`.

### Build from Source

Requires Rust (`stable` toolchain) and a C compiler (`gcc` / `clang`) for Native AOT & ASan builds.

```bash
git clone --branch v1.5.0 https://github.com/MysticMoods/Blaze.git
cd Blaze
cargo build --release
cargo install --path .
blaze version
```

### Projects, Packages & Updates

```bash
blaze init demo_app                                 # Create starter blaze.toml + src/main.bl
blaze install control_deck                          # Install package to .blaze/packages/ (+ blaze.lock SHA-256)
blaze install ./local_pkg --global                  # Install globally into ~/.blaze/packages/
blaze list                                          # Show stdlib, project, and global packages
blaze remove control_deck                           # Remove package and update manifest/lockfile
blaze upgrade --check                               # Check core release, add-ons, and installed packages
blaze upgrade                                       # Verify SHA-256, swap binaries + stdlib atomically
```

Write `hello.bl` and run or compile it across targets:

```blaze
def greet(name: str) -> str {
    return f"Hello from {name}!"
}

print(greet("Blaze v1.5.0"))
```

```bash
blaze run hello.bl                                  # Bytecode VM
blaze check hello.bl                                # Strict type & name checker
blaze build --target native hello.bl -o hello       # Native AOT executable (-O2, zero-leak ARC)
blaze build --target wasm32 dashboard.bl            # Pure-Rust WASM32 + ES glue
blaze build --target rp2040 pico_node.bl            # Native RP2040 Thumb-1 .uf2
blaze inspect --target c hello.bl                   # Live bytecode / C / WAT / Thumb-1 inspector
```

---

## Multi-Target Architecture

| Target | CLI Flag | Key Capabilities |
| --- | --- | --- |
| **Bytecode VM** | `blaze run` | Stack VM with inline attribute/call caches, REPL, sandboxing (`blaze.json` capabilities), `blaze test` |
| **Native AOT C** | `--target native` | `# @strict` unboxed C primitives & slices, pointer-unwound ARC (`0` ASan/LSan leaks), `aio` `poll(2)` coroutines, SQLite, JSON, zero-libffi `c_import`/`extern def` |
| **WebAssembly** | `--target wasm32` | Pure-Rust emitter (`wasm.rs`) + JS glue (`wasm_glue.rs`), auto-growing linear memory, `@wasm_export`, Canvas/DOM/WebSocket `web` bindings |
| **RP2040 Bare Metal** | `--target rp2040` | Direct ARMv6-M Thumb-1 encoder (`rp2040.rs`), valid RP2040 `boot2` CRC32 & `.uf2` packager, `@packed` structs, MMIO `volatile_read`/`volatile_write` |

---

## Benchmarks (`v1.5.0`)

Measured as median wall-clock time and Peak RSS (`/usr/bin/time -v`) over **5 runs** (1 warm-up excluded) via [bench/v150_suite.py](bench/v150_suite.py):

- **Machine:** 13th Gen Intel Core i5-13420H (12 logical CPUs), 14 GiB RAM
- **OS:** Ubuntu 26.04.1 LTS (`Linux 7.0.0-48-generic x86_64`)
- **Toolchains:** `blaze 1.5.0`, `gcc 15.2.0 (-O3)`, `rustc 1.98.1 (-O)`, `python3 3.14.4`

| Workload | Blaze Native (`# @strict` / `--target native`) | Blaze VM (`blaze run`) | C (`gcc -O3`) | Rust (`rustc -O`) | Python 3.14 |
| --- | ---: | ---: | ---: | ---: | ---: |
| **`fib(35)`** | **12.31 ms** / 2.08 MB | 1,171.91 ms / 9.00 MB | 12.33 ms / 1.64 MB | 23.94 ms / 2.07 MB | 576.56 ms / 11.75 MB |
| **Sieve 1M** | **4.60 ms** / 2.69 MB | 229.98 ms / 39.46 MB | 3.93 ms / 2.38 MB | 4.38 ms / 3.07 MB | 20.30 ms / 13.30 MB |
| **10k CSV + SHA-256** | **219.60 ms** / 7.12 MB | 8,481.39 ms / 15.29 MB | 6.57 ms / 1.91 MB | 11.50 ms / 5.54 MB | 31.06 ms / 20.68 MB |

| Async HTTP (2,000 reqs @ c=32) | Median Throughput | Peak RSS |
| --- | ---: | ---: |
| **Blaze Native AOT `aio`** (`--target native`) | **16,876.6 req/s** | **2.55 MB** |
| **Python 3.14 `asyncio`** | 15,472.6 req/s | 20.83 MB |

---

## Core 10 Standard Library (`stdlib/`)

Written in Blaze (plus minimal C FFI wrappers for POSIX regex/sockets), ASan/LSan-verified with locked tests in [tests/stdlib_core10/](tests/stdlib_core10/):

`cli` · `path` & `fs` · `datetime` · `csv` · `toml` · `log` · `hash` & `uuid` · `math` · `testing` · `regex` (`--target native`) · `http_client` (`--target native`)

Automatically resolved from `~/.blaze/stdlib/` when installed (or pass `BLAZE_PATH="$PWD/stdlib"` when running uninstalled from a source checkout).

---

## Flagship Demo: 3-Target Control Deck ([apps/control_deck/](apps/control_deck/README.md))

A full-stack Hardware & System Control Deck compiling one shared `@packed` CRC16 binary protocol ([protocol.bl](apps/control_deck/protocol.bl)) simultaneously to:

1. **RP2040 Edge Node ([pico_node.bl](apps/control_deck/pico_node.bl))**: Reads ADC0 & GPIO state and streams 16-byte frames over UART0.
2. **Native AOT Hub Daemon ([hub_daemon.bl](apps/control_deck/hub_daemon.bl))**: Parses [deck.toml](apps/control_deck/deck.toml), reads `/proc/loadavg` and `/proc/meminfo`, maintains a SHA-256 audit chain, persists frames to SQLite, broadcasts SSE `/events`, triggers webhook POSTs, and supports `--simulate-pico`.
3. **WASM32 Web Dashboard ([dashboard.bl](apps/control_deck/dashboard.bl), [index.html](apps/control_deck/index.html))**: Zero-heap live dual-trace oscilloscope & binary command sender.

Run end-to-end verification: `python3 apps/control_deck/test_e2e.py`.

---

## Documentation, Textbook & IDE Support

- **The Blaze Book (`v1.5.0`)**: 18 chapters + 2 appendices + 9 SVG diagrams — [docs/book/README.md](docs/book/README.md) (download `Blaze-v1.5.0-Textbook.pdf` on [GitHub Releases (`v1.5.0`)](https://github.com/MysticMoods/Blaze/releases/tag/v1.5.0) or build locally with `tools/build_book_pdf.py`)
- **LLM Grammar Cheatsheet**: [docs/BLAZE_CHEATSHEET.md](docs/BLAZE_CHEATSHEET.md)
- **VS Code & Antigravity Extension**: [vscode-blaze/README.md](vscode-blaze/README.md) (`blaze lsp` target switcher, Codegen Inspector, BOOTSEL Pico flasher, Serial Monitor — prebuilt `blaze-lang-1.5.0.vsix` on [GitHub Releases (`v1.5.0`)](https://github.com/MysticMoods/Blaze/releases/tag/v1.5.0))
- **Prebuilt Binaries & RP2040 Firmware**: Linux `x86_64` tarball and Control Deck `pico_node.uf2` on [GitHub Releases (`v1.5.0`)](https://github.com/MysticMoods/Blaze/releases/tag/v1.5.0)
- **Contributing & Release History**: [CONTRIBUTING.md](CONTRIBUTING.md) · [CHANGELOG.md](CHANGELOG.md) · [LICENSE](LICENSE)
