# Council decision (2026-12-27)

Five members (architect, semantics, performance, targets, skeptic); reports are in 1-..5-*.md.
Goal (fixed): one language, same correct answer on VM, C, WASM and RP2040, fast everywhere, no target left behind.

## Unanimous
1. **Plain `int` = Python's int on every target.** A checked i64 fast path (one branch), promoted to bigint
   where the runtime has a heap. Where it has none, the same `OverflowError` message on every target.
   **Never wrap silently, never truncate to 32 bits.**
2. **Fixed-width types (`i8`..`u64`, `i32`, `i64`) are opt-in machine types.** Overflow raises the same
   error everywhere; wrapping only when asked for by name; `as` truncates two's-complement, on the VM too.
3. **Division everywhere:** `/` gives a float, `//` floors, `%` takes the divisor's sign, /0 raises.
4. **Evaluation order:** left to right, every argument before the call (Python's rules).
5. **Text:** the VM's `format_value` is the reference (keeping `nil`, `true`, `"..."`, `b".."`), with NaN → `nan`.
6. **A backend refuses what it cannot do correctly**, at compile time, with a readable message. A wrong
   answer that looks like support is the worst outcome.
7. **IR shape:** typed three-address code, structured control flow (If/Loop/Break), no SSA yet; `Int`
   and `I64` are distinct types; explicit Box/Unbox; one capability table per target and one shared
   refusal pass with spans. Type inference happens once (reusing the typechecker); no backend keeps its own.
8. **The VM moves onto the IR last**, only at full conformance and no slower.

## Disagreement and ruling
Fixes first (skeptic, semantics, targets, performance) or IR first (architect)?
**Ruling: fix *silent wrong answers* first, nothing else.** Every member agrees these are the worst
failures, and each fix comes with a hand-written spec case, which the IR inherits. Missing *features*
(match, `:=`, classes on C/WASM, "Discriminant(N)" refusals) wait for the IR, since it replaces that code.

## Silent wrong answers found (to fix first)
- WASM: print(non-string) is blank; `//` and `%` truncate; `+ - *` wrap; `int` is i32.
- RP2040: int/i64 are cut to 32 bits; `//` and `%` are unsigned; /0 gives 0.
- C: print prints arguments before evaluating the later ones; bytes print as b'..'.
- VM: prints NaN (not nan); ignores `as`; NaN comparison raises (Python returns False).

## Plan, one session per step
1. **Ratchet:** run.py `--baseline`/`--check`, a committed baseline, and CI fails if a PASS regresses.
   Spec cases (hand-written, Python-checked) are never regenerated from the VM.
2. **Honesty fixes**, each with a spec case: WASM print by type + floor `//`/`%` + checked ops + int as
   i64; RP2040 refuses int/i64 and signed `//`/`%` until correct, and raises on /0; VM `nan`; C argument order.
3. **RP2040 runs tests:** an in-repo Thumb-1 simulator (`src/rp2040_sim.rs`) and print over UART0
   (115200 8N1); run.py runs the images. About 2 sessions.
4. **Speed gate:** `tools/icount.py` gains a mode for compiled binaries; a phase fails if instruction counts grow >0.5%.
5. **IR phase 1:** `src/ir/` for scalars + print + structs; WASM emits from it, then C; a "lowered via IR"
   count must never drop; each old path is deleted once covered.
Later: RP2040 on the IR, dynamic values (phase 3), VM `as`, a C bigint, the VM on the IR (phase 4).

## Refused by the council
Wrapping plain int; a default heap on RP2040; semihosting; approximate float printing; SSA/optimizer now;
a big-bang rewrite; the VM first; growing the generated corpus before the ratchet; the newline grammar change during this work.
