# Plan 004: 3-Target Hardware Telemetry & Live Oscilloscope

**Goal:** Build an end-to-end 3-target Blaze monorepo in `/mnt/Projects/Blaze/john/blaze/examples/telemetry/` sharing a single binary protocol (`protocol.bl`) simultaneously across a Raspberry Pi Pico (`.uf2`), a Native AOT Linux Telemetry Hub (`--target native`), and a 60 FPS WASM32 Canvas Oscilloscope (`--target wasm32`), and verify all 5 stress/failure modes.

## Pre-Check Findings (Targeted Compiler Upgrades Needed)

Before all 4 layers can compile cleanly from one shared `protocol.bl`, inspecting `rp2040.rs`, `wasm.rs`, and `codegen.rs` showed three real gaps we should handle upfront:
1. **`src/wasm.rs` + `src/wasm_glue.rs`:** Needs `StatementNode::SetIndex` (`buf[i] = byte`), static/fixed byte arrays (`[u8; N]`), `web.request_animation_frame`, and binary-safe WebSocket delivery using a reusable scratch buffer so 60 FPS redraws do not grow linear memory monotonically.
2. **`src/rp2040.rs`:** Currently lowers scalar locals/globals + `volatile_read`/`write`; needs static byte buffers (`[u8; N]`) + indexed `ldrb`/`strb` (and/or `@packed struct` field offsets) so `protocol.bl`'s zero-alloc encoder + UART0 TX compiles directly into `.uf2`.
3. **`src/codegen.rs` (Async State Machine):** Verify & harden `async def` C lowering when `try`/`catch`/`finally` wraps `while` loops and conditional `await`s (`aio` channel timeouts & WebSocket client registry without ARC reference cycles).

## Execution Stages

### Stage 1: Compiler Parity Upgrades + Shared `protocol.bl` + VM Generator
- **Compiler upgrades:** Add `SetIndex` / fixed buffer / `request_animation_frame` + reusable scratch memory to `src/wasm.rs` + `src/wasm_glue.rs`; add static byte buffer + `ldrb`/`strb` + packed-struct lowering to `src/rp2040.rs`.
- **`examples/telemetry/protocol.bl` (`@strict`):**
  - `@packed struct TelemetryPacket` (magic `u16`, seq `u32`, channel `u8`, gpio_state `u8`, sample_mv `u16`, timestamp_ms `u32`, crc16 `u16` — 16 bytes, little-endian).
  - `enum TelemetryCmd { SetRate(u16), ToggleGpio(u8), Ping }`
  - Zero-alloc `encode_packet` / `decode_packet` + `crc16_ccitt`.
- **`examples/telemetry/sim_pico.bl` (`blaze run` VM generator):**
  - Streams synthetic high-frequency sine/square packets encoded with `protocol.bl` over TCP at high rate, and accepts `TelemetryCmd` control packets back.

### Stage 2: Native AOT Telemetry Hub (`examples/telemetry/hub.bl` -> `--target native`)
- **Deep Async Ingestion:** `async def` device & WebSocket handlers with `try`/`catch`/`finally`, `while`, conditional `await`, and timeout/select channel handling; harden `src/codegen.rs` if any async state-machine or ARC leak surfaces.
- **SQLite + FFI:** Batch frames into `sqlite`, archive batches via `ffi` (`zlib` `crc32` / `compress2`), and broadcast RFC 6455 WebSocket frames (`crypto.sha1` + base64) to connected browser clients + serve static dashboard assets.

### Stage 3: 60 FPS WASM32 Live Oscilloscope UI (`examples/telemetry/dashboard.bl` -> `--target wasm32`)
- Connects via `web.ws_connect`, decodes binary frames using `protocol.bl` + verifies CRC16, plots a 60 FPS scrolling oscilloscope trace + trigger/voltage readout on `<canvas>`, and sends `SetRate` / `ToggleGpio` control frames back.
- Verify Node 24 headless WASM simulation + real WebSocket round-trip against the Native AOT hub without linear-memory growth.

### Stage 4: RP2040 Edge Firmware (`examples/telemetry/pico_edge.bl` -> `--target rp2040`) + 5 Failure-Mode Stress Tests
- Compile bare-metal RP2040 `.uf2` sampling/generating waveforms, toggling GPIO 25, computing CRC16 via shared `protocol.bl`, and streaming packets over RP2040 UART0 (`0x40034000`, 115200 baud) with `volatile_read`/`volatile_write`.
- **Automated Verification (`tests/telemetry_stress.rs`):**
  1. Cross-target binary & CRC16 parity (`sim_pico` VM == `hub` C11 AOT == `dashboard` WASM32 == `pico_edge` Thumb-1 `.uf2` static packet).
  2. Deep async control-flow & Native AOT sustained burst soak test (500+ pkt/s, checking RSS stability / zero unbounded leak).
  3. 60 FPS WASM frame-loop memory stability check (`memory.buffer.byteLength` + `__heap_ptr` bounded under repeated ticks).
  4. LSP responsiveness benchmark (`hover`, `completion`, `check`) across the multi-file codebase (~1,500+ lines).
