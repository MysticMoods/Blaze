# Pragmatic skeptic

**Recommendation:** make the scoreboard a CI ratchet first, then three cheap fixes whose meaning the IR keeps, then the IR for the scalar core only.

- **Order (B):** first fix WASM print by value type (src/wasm.rs:1659), VM NaN, and C print argument order (codegen.rs ~5608). Don't fix WASM "Discriminant(N)" refusals one by one (just reword them), and don't add match/:=/classes to C or WASM: the IR replaces that code. Don't extend WASM's own type inference (wasm.rs:989).
- **Risk (E):** the IR stalls halfway, leaving two paths per backend that both rot. Contain it with a ratchet: a committed baseline.json, and CI fails if any PASS regresses. Migrate one backend at a time, deleting the old path in the same phase. Phase 1 = i64, f64, bool, if, while, for-range, calls, structs, print.
- **D:** UART0 print, run under the rp2040js emulator (npm; node is already used).
- **A:** whatever is decided becomes a hand-written case first.
- **Steps:** 1 ratchet (run.py --baseline/--check, baseline.json, CI step); 2 WASM print by type; 3 NaN + C eval order. Then plan 002, scalar core only, C first.
- **Refuse:** growing the corpus before the ratchet; the VM on the IR before phase 4; designing the full IR up front; the newline grammar change during this work.
