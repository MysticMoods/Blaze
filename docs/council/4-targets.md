# Embedded & web targets specialist

**Recommendation:** make RP2040 runnable in tests before building more for it (its compile-only column hides wrong answers): a small in-repo Thumb-1 simulator, print over UART0, and fix WASM print by type now.

- **A:** RP2040 silently gives wrong answers.
  - Int/I64/U64 are cut to I32 (rp2040.rs:417).
  - `//` and `%` are unsigned and give 0 on divide-by-zero (rp2040.rs:1455-1495).
  - `int` = Python's int everywhere. With no bigint: i64 plus an overflow check, raising a clear error. Never truncate.
- **D:**
  - Print = UART0, GP0/GP1, 115200 8N1. About 20 register writes in the reset handler (rp2040.rs:~700), plus a putc routine and an integer-to-digits routine streaming with no heap.
  - An end-marker byte when main returns; errors print the VM's exact text and stop. No semihosting (it hangs real boards).
  - No emulator here (QEMU has no RP2040; Renode is heavy). Write src/rp2040_sim.rs, which interprets only the opcodes ThumbAsm emits. It reads the UF2, takes SP and start from the vector table at 0x10000100, and models flash, SRAM and the UART0 registers. Branch-to-self = end; there is a step limit; an unknown opcode = crash.
  - The freestanding C path should use the same UART contract.
- **Truly impossible without a heap:** values whose size is known only at run time and that outlive their expression (growing lists, dict/set, stored or returned strings of run-time length, returned str(), escaping closures, bigint).
- **Only unimplemented:** print of int/bool/string literals, str() streamed inside print, numeric f-strings, range with a step, signed // and %, i64 in register pairs, softfloat, string literals in flash, min/max, scalar tuples, match on scalars, 5+ parameters.
- **WASM:**
  - Print by inferred type (log_i64 as a JS BigInt, log_f64, bool); the glue formats floats by Python's rules (exponent past -4 or 16, `.0`, inf/nan).
  - str(int) inside WASM with the bump allocator; length-prefixed UTF-8 strings.
  - Dynamic values copy the C tagged-Value layout, generated from the IR.
  - The bump allocator never frees: phase 3 needs arenas or RC.
- **E:** an unverifiable backend giving wrong answers that look like support. Rule: an op with no defined meaning is refused.
- **Steps:** 1 WASM print by type (wasm.rs:1659/1989, wasm_glue.rs:99); 2 RP2040 honesty (refuse Int/I64/U64 and signed //,%; stop on /0); 3 rp2040_sim.rs plus UART print, with run.py running the images (about 2 sessions).
- **Refuse:** a default heap on RP2040; semihosting or USB serial; JS String(x) for floats; new WASM features before the IR (beyond print).
