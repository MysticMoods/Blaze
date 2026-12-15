# Blaze 3-Target Hardware & System Control Deck

A flagship monorepo application compiled from one shared Blaze codebase across three execution targets:

| Layer | File | Target | Role |
| --- | --- | --- | --- |
| **Shared Protocol** | [protocol.bl](protocol.bl) | `# @freestanding` + `# @strict` | `@packed` 16-byte `ControlFrame`, `ControlCmd`, CRC16-CCITT pack/unpack/verify |
| **Edge Firmware** | [pico_node.bl](pico_node.bl) | `--target rp2040` | Bare-metal RP2040 ADC0 + GPIO25/GPIO15 sampler & UART0 command loop (`.uf2`) |
| **Telemetry Hub** | [hub_daemon.bl](hub_daemon.bl) | `--target native` | Native AOT HTTP + SSE server, TOML config ([deck.toml](deck.toml)), Linux `/proc` reader, SHA-256 chain, SQLite archival, webhook alerts, `--simulate-pico` |
| **Browser UI** | [dashboard.bl](dashboard.bl) + [index.html](index.html) | `--target wasm32` | Zero-heap WASM32 frame decoder, dual Canvas 2D scope, binary command formatter |

## Quick Start

### 1. Build All Three Targets

```bash
cd /mnt/Projects/Blaze/john/blaze

# Protocol parity check
blaze run apps/control_deck/test_protocol.bl

# Raspberry Pi Pico UF2 firmware (10 KB Thumb-1)
blaze build --target rp2040 apps/control_deck/pico_node.bl
blaze inspect --target rp2040 apps/control_deck/pico_node.bl

# WASM32 Live Oscilloscope (~4 KB .wasm + JS glue)
blaze build --target wasm32 apps/control_deck/dashboard.bl

# Native AOT Hub Daemon
BLAZE_PATH="$PWD/stdlib" blaze build --target native apps/control_deck/hub_daemon.bl -o /tmp/hub_daemon
```

### 2. Run Locally (`--simulate-pico` or Physical Pico)

```bash
# Simulated Pico + live Linux /proc/loadavg & /proc/meminfo
/tmp/hub_daemon --config apps/control_deck/deck.toml --simulate-pico

# Or connected RP2040 over USB UART
/tmp/hub_daemon --config apps/control_deck/deck.toml --serial /dev/ttyACM0
```

Open `http://127.0.0.1:18800` in your browser to view the live dual-trace WASM32 dashboard and toggle GPIO25 or ADC thresholds.

### 3. End-to-End Verification (Includes ASan / LSan)

```bash
python3 apps/control_deck/test_e2e.py
```

This compiles and executes the Native AOT daemon under `gcc -fsanitize=address,leak` (`0` leaks), streams `/events` SSE binary frames into Node.js running `dashboard.wasm`, tests `/api/status`, `/api/history`, `/api/cmd`, webhook alert delivery, and clean shutdown.
