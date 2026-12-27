# Semantics guardian

**Recommendation:** write every operation's meaning down once, as spec conformance cases. The VM's formatter is the reference for text; Python is the reference for ints, division and evaluation order. Fix silent wrong answers first.

- **New silent wrong answers found in the source:**
  - WASM `//` and `%` truncate (wasm.rs:1832-1834), so -7//2 = -3; its + - * wrap (wasm.rs:1829).
  - RP2040 divides unsigned, and /0 gives 0 (rp2040.rs:1455).
  - The VM ignores `as` (compiler.rs:2195): `260 as u8` is 260 on the VM, 4 in C.
  - C prints bytes as b'..' where the VM prints b".." (codegen.rs:~1116).
  - The VM raises on NaN comparison (vm.rs:6966); Python returns False.
- **A:**
  - Plain int = Python's unbounded int everywhere: a checked i64 fast path, promoted to BigInt where the runtime has one (the VM; C after a bigint port), otherwise the same "OverflowError: int exceeds 64 bits on <target>" everywhere. Never wrap; never i32 on RP2040.
  - The IR constant-folds with BigInt, which fixes the 7 C crashes (`(1 << 63) - 1`).
  - Fixed widths i8..u64 are opt-in: overflow raises everywhere; `as` truncates two's-complement; float→int saturates, NaN → 0. The VM must honour `as`.
  - `/` gives a float, `//` floors, `%` takes the divisor's sign, and /0 raises "Division by zero" everywhere.
- **D:**
  - format_value (instructions.rs:1460) is the reference; keep nil/true/double quotes/b"..".
  - Fix VM NaN → nan (instructions.rs:1250). NaN comparison should follow Python, or be a documented deviation.
  - C gets one runtime formatter that copies format_value; WASM picks the formatter by static type.
  - RP2040 sends the same bytes over UART0. Float printing there stays refused until shortest round-trip is ported.
- **Evaluation order:** left to right, all arguments before the call; `a[i()] = f()` runs f first; `a[i()] += f()` runs i first; a chain evaluates its middle once. A three-address IR makes this structural.
- **E:** VM bugs become the spec. Hand-written spec cases checked against CPython's rules, never regenerated from the VM.
- **Steps:** 1 NaN + text cases (nan/inf, nested strings, bytes; C bytes repr); 2 division and eval-order cases, WASM floor //,% + checked ops, RP2040 raises on /0 and refuses signed division; 3 a real `as` Cast instruction in the VM.
- **Refuse:** wrapping int; i32 int on RP2040; switching to None/True spellings; approximate float printing; regenerating .out from the VM without a human check.
