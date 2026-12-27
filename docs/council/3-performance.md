# Performance engineer

**Recommendation:** overflow checks become explicit IR ops: one predictable branch on the hot path, with the rare case (bigint or an error) out of line. Every phase must prove "no slower" with exact instruction counts.

- **A:** promoting and erroring cost the same on the hot path; wrapping buys no real speed. Plain `int` = Python (an i64 fast path, bigint where there is a heap; the VM already does this, instructions.rs:2228). Fixed widths (i32/i64/u8) raise an error on overflow everywhere; wrapping only by name (`wrapping_add`).
  - C's checked_mul divides on every multiply (codegen.rs:1174); use `__builtin_*_overflow`.
  - **WASM maps `int` to i32 and wraps silently (wasm.rs:28-35).** Wrong answer.
  - **RP2040 maps int/i64 to I32 (rp2040.rs:416).** Silent wrap. Use i64 (adds/adcs + bvs). No heap means an overflow error; narrow a value to 32 bits where its range is proven.
- **B:** quick fixes first; the eval-order fix is free.
- **C:** three-address code over typed virtual registers; box/unbox as explicit ops; a per-target capability table. The VM goes last and must reproduce today's fused instructions.
- **E:** a silent slowdown no golden test sees (the ForLocal 20% precedent). Gate every phase.
- **Steps:** 1 perf gate (icount ab plus a new `exe` mode, fail on +0.5%); 2 builtin overflow checks in C; 3 stop silent i32 wrapping on WASM/RP2040, with limit cases.
- **Refuse:** wrapping as what plain `int` means; the VM on the IR before the gate; convenient boxing; any speedup that changes an output.
