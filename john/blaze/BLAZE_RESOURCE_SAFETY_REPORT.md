# Blaze Resource Safety Report

**Repository:** `/mnt/Projects/Blaze/john/blaze`  
**Date:** 2026-11-27

---

## 1. Findings Independently Confirmed

1. **Unbounded recursion in CLI & REPL execution**
   - `Isolate::new()` initialized `Sandbox::unrestricted()` with `Limits::default()`, where `depth` was `None`.
   - Verified in REPL: `f(5000)` succeeded, and `def f() { return f() }; f()` under `ulimit -v 524288` (512 MB) aborted with `memory allocation of 436207616 bytes failed` (exit code `134`).
2. **Unbounded recursion in default embedded `Engine`**
   - `Engine::new()` and `Engine::with_capabilities()` inherited `Sandbox::unrestricted()`'s `Limits` (`depth: None`, `steps: None`, `time: None`, `heap_objects: None`).
3. **Recursion-limit bypass via 1024-instruction check cadence**
   - `isolate.sandbox.exceeded(1024, depth, ...)` was only invoked in `Fast::Checks` every 1024 instructions, allowing recursive call chains completing within 1024 instructions to bypass `Limits.depth`.
4. **Large sequence repetition (`[0] * 400000000`, `"a" * 1000000000`)**
   - `repeat_sequence` used `const MAX_REPEAT: i64 = 1 << 30` (1,073,741,824 elements) regardless of element size (`Value` is 32 bytes), and bypassed `Limits::heap_objects` because a repeated list is 1 heap object.
   - Verified under `ulimit -v 524288`: `[0] * 400000000` aborted with `memory allocation of 12800000000 bytes failed` (exit code `134`).
5. **`struct.pack("1000000000x")` & integer overflow in `struct_mod.rs`**
   - `parse_format` used unchecked arithmetic (`num = num * 10 + ...` and `offset += ...`) and pushed `repeat` `ParsedField` entries in a loop for `'x'` padding before allocating `vec![0u8; parsed.size]`.
   - Verified: `struct.calcsize("999999999999999999999x")` panicked at `src/struct_mod.rs:124:27: attempt to multiply with overflow`; `struct.pack("1000000000x")` under `ulimit -v 524288` aborted with `memory allocation of 402653184 bytes failed` (exit code `134`).
6. **Additional unbounded allocations & thread-limit bypass**
   - `bytearray(400000000)` aborted trying to allocate 12.8 GB (`vec![Value::Int(0); *n as usize]`).
   - `list(range(400000000))` / `Value::range_to_vec` aborted trying to allocate 12.8 GB.
   - `"a".center(1000000000)` (and `ljust`, `rjust`, `zfill`, `expandtabs`, `join`, `replace`, `+` concatenation) had no pre-allocation size checks; `"a".center(1000000000)` aborted trying to allocate 499,999,999 bytes under `ulimit -v 524288`.
   - `thread.spawn` created a fresh `VM::new(&bytecode)` on a new OS thread without copying the parent isolate's `Limits` or `Capability` set.

## 2. Findings Disproved / Existing Protections

- **Lazy `range(...)`**: `range(start, stop, step)` itself is `O(1)` in memory (`Value::Range(Rc<(i64, i64, i64)>)`) and does not allocate when iterated (`for i in range(10_000_000)`). Only materialization (`range_to_vec` / `sequence_items`) was unbounded.
- **Integer exponentiation (`pow_values`)**: Already rejected exponents not fitting in `u32` (`src/vm.rs`).
- **Native callback re-entry (`call_value`)**: Already bounded by `MAX_NATIVE_DEPTH = 64` (`src/vm.rs`), and CLI/REPL/spawned threads reserve a 64 MB stack (`on_big_stack` / `THREAD_STACK_BYTES`).
- **Existing `Sandbox` controls**: `Limits { time, steps, depth, heap_objects }` and `Interrupt` already existed and were uncatchable once triggered at the 1024-instruction check.

## 3. Root Cause of Each Confirmed Issue

1. `Sandbox::unrestricted()` and `Engine::new()` defaulted all `Limits` fields to `None`.
2. `enter_plain`, `CallMethod`, `enter_frame`, and `resume_with` pushed frames onto `self.frames` and slots onto `self.stack` without checking `depth` or `stack_depth`.
3. `repeat_sequence`, `bytearray`, `Value::range_to_vec` / `sequence_items`, `Instruction::Add`, and string padding/joining/replacing builtins allocated `Vec` / `String` buffers using unchecked sizes or a hardcoded `1 << 30` element cap.
4. `struct_mod::parse_format` parsed repeat counts and accumulated offsets with unchecked `+` / `*` and materialized per-byte `FieldType::Pad` entries.
5. `thread.spawn` initialized a new thread-local `Isolate` with `Sandbox::unrestricted()` instead of inheriting the spawning isolate's `Limits` and `Capability` set.

## 4. Files Modified

- [src/sandbox.rs](file:///mnt/Projects/Blaze/john/blaze/src/sandbox.rs)
- [src/embed.rs](file:///mnt/Projects/Blaze/john/blaze/src/embed.rs)
- [src/vm.rs](file:///mnt/Projects/Blaze/john/blaze/src/vm.rs)
- [src/instructions.rs](file:///mnt/Projects/Blaze/john/blaze/src/instructions.rs)
- [src/struct_mod.rs](file:///mnt/Projects/Blaze/john/blaze/src/struct_mod.rs)
- [src/builtins.rs](file:///mnt/Projects/Blaze/john/blaze/src/builtins.rs)
- [src/callbacks.rs](file:///mnt/Projects/Blaze/john/blaze/src/callbacks.rs)
- [src/stdlib.rs](file:///mnt/Projects/Blaze/john/blaze/src/stdlib.rs)
- [tests/resource_safety.rs](file:///mnt/Projects/Blaze/john/blaze/tests/resource_safety.rs) *(new)*

## 5. Design Decisions

- **Safe `Limits::default()`**: `Limits::default()` now enables `depth: Some(1000)`, `stack_depth: Some(65_536)`, `max_collection_len: Some(2_000_000)`, and `max_string_bytes: Some(16 * 1024 * 1024)`, while leaving `time`, `steps`, `heap_objects`, and `max_memory_bytes` as `None`. `Limits::cli_default()` uses `stack_depth: Some(131_072)` and `max_string_bytes: Some(64 * 1024 * 1024)`. `Limits::unbounded()` is provided for callers that explicitly want all `None`.
- **Backwards compatibility**: Existing `Limits { time: Some(...), ..Limits::default() }` struct literals continue to compile and retain safe recursion/allocation defaults.
- **Catchable single-operation errors**: Exceeding `depth`, `stack_depth`, `max_collection_len`, `max_string_bytes`, `max_memory_bytes` (single-alloc check), or integer overflow returns standard `RecursionError`, `MemoryError`, or `OverflowError` runtime errors so scripts can catch them and the REPL/`Engine` remain usable. `steps`, `time`, `heap_objects`, and `Interrupt` remain uncatchable sandbox aborts.

## 6. Implementation Details

- **`src/sandbox.rs`**: Added `stack_depth`, `max_collection_len`, `max_string_bytes`, and `max_memory_bytes` to `Limits`, plus `Sandbox::check_depth`, `Sandbox::check_collection_len`, `Sandbox::check_string_bytes`, and isolate-scoped helpers.
- **`src/embed.rs`**: Set `Limits::default()` in `Engine::with_capabilities`.
- **`src/vm.rs`**: Enforced `check_depth` in `enter_plain`, `CallMethod`, `enter_frame`, and `resume_with`; replaced `MAX_REPEAT` in `repeat_sequence` with checked multiplication and `check_string_bytes`/`check_collection_len`; guarded `bytearray(n)`, `Instruction::Add`, `iterable_to_vec`, and added `try_sequence_items`.
- **`src/instructions.rs`**: Added `Value::try_range_to_vec` checking `range_len` against `check_collection_len`.
- **`src/struct_mod.rs`**: Used `checked_mul`/`checked_add` for repeat counts and offsets, removed `FieldType::Pad` loop allocation for `'x'`, and enforced `check_collection_len` / `check_string_bytes` before field/buffer allocation.
- **`src/builtins.rs`**: Added pre-allocation byte checks to `str_center`, `str_ljust`, `str_rjust`, `str_zfill`, `str_expandtabs`, `str_join`, `str_replace`, and updated `dict_update`, `dict_fromkeys`, `operand_keys` to use `try_sequence_items`.
- **`src/callbacks.rs`**: Preserved `MemoryError:`, `RecursionError:`, `OverflowError:`, `TimeoutError:`, and `KeyboardInterrupt:` prefixes in `items_of` instead of wrapping them as `TypeError`.
- **`src/stdlib.rs`**: Propagated parent isolate `Capability` set and `Limits` into `thread.spawn` child VMs.

## 7. New Tests

Added [tests/resource_safety.rs](file:///mnt/Projects/Blaze/john/blaze/tests/resource_safety.rs) with 9 integration tests covering:
- Default recursion limits in `Engine::new()` and VM survival.
- Exact call-entry depth enforcement (eliminating the 1024-instruction bypass).
- Catchable `RecursionError` and `MemoryError` with valid post-error VM state.
- Large repetition rejection (`[0] * 400000000`, `(0,) * 400000000`, `"a" * 1000000000`, `b"a" * 1000000000`).
- `struct.pack` / `struct.calcsize` large-format rejection and repeat-count overflow handling.
- `bytearray(400000000)`, `list(range(400000000))`, `[*range(400000000)]`, `",".join(range(400000000))`, and string padding/expansion bounds (while preserving lazy `range` iteration).
- Custom stricter `Limits` (`max_collection_len`, `max_string_bytes`, `max_memory_bytes`, `stack_depth`).
- CLI (`blaze run`) and REPL (`blaze` stdin) default enforcement and REPL recovery.
- `thread.spawn` inheriting parent `Limits`.

## 8. Test Results

- `cargo test --test resource_safety --test sandbox --test embed`:
  - `embed`: 9 passed, 0 failed
  - `resource_safety`: 9 passed, 0 failed
  - `sandbox`: 9 passed, 0 failed
- `cargo test` (full run):
  - `lib` unit tests: 280 passed, 0 failed
  - `c_backend`: 3 passed, 0 failed
  - `cli`: 31 passed, 0 failed
  - `embed`: 9 passed, 0 failed
  - `examples`: 0 passed, 1 failed (pre-existing failure on untracked freestanding examples `examples/arduino_blink.bl`, `examples/hello_kernel.bl`, `examples/web_counter.bl` lacking `.out` files / freestanding `@section`/`@wasm_export` support in interpreter mode)
- `cargo test --test golden --test lsp --test vscode_client`:
  - `golden`: 4 passed, 0 failed
  - `lsp`: 10 passed, 0 failed
  - `vscode_client`: 1 passed, 0 failed
- `cargo clippy --tests -- -D warnings`:
  - 0 warnings in any modified file; failed on pre-existing `src/codegen.rs:1475:35` (`clippy::useless_format`).
- `rustfmt --check`: `rustfmt` component is not installed in the active Rust toolchain.

## 9. Remaining Limitations

- **Cumulative memory accounting**: `max_memory_bytes` currently bounds individual collection/string/buffer allocations; it does not track cumulative bytes across many distinct small allocations (use `heap_objects` and `steps` / `time` for loop-based accumulation).
- **Embedded host thread stack size**: `Engine` runs on the caller's thread stack, whereas CLI/REPL/spawned threads use 64 MB (`on_big_stack`). On hosts with small thread stacks (e.g. 1 MB on Windows), deeply nested native callback re-entry (`MAX_NATIVE_DEPTH = 64`) could still exhaust the host C stack before reaching 64.
- **Unchecked `stdlib.rs` `sequence_items` callers**: A few helpers in `src/stdlib.rs` still call `sequence_items` rather than `try_sequence_items` (e.g., `itertools` / `statistics` helpers).

## 10. Potential Bypasses Still Requiring Investigation

- **Loop-based growth within `max_collection_len`**: Incrementally appending to a list (`xs.append(x)`) or concatenating strings in a loop up to `max_collection_len` / `max_string_bytes` across many iterations is bounded by `steps`/`time`/`heap_objects` when enabled, but `list.append` and `list.extend` themselves do not currently check `max_collection_len`.
- **`gc_collect` recursive `mark`**: Deeply nested acyclic/cyclic object graphs (e.g. a linked list of 10,000 dicts) are marked recursively on the Rust stack in `gc_collect`, which could overflow small host thread stacks in embedded mode.
- **Parser / compiler recursion**: Deeply nested expressions or blocks in untrusted Blaze source code are parsed/compiled recursively before VM execution.
