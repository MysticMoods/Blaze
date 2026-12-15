# Blaze Master Plan: From Scripting VM to Universal Systems-to-Web Language

> **Goal:** Make Blaze capable of running on bare-metal microcontrollers (Arduino), booting OS kernels from scratch, powering full-stack web applications, and enforcing security by default — while keeping the clean, approachable ergonomics that make developers love writing it.

---

## 1. Honest Baseline: Where Blaze Stands Today

Based on the current `v1.2.0` codebase:

| Component | Current State | Gap vs. Vision |
| :--- | :--- | :--- |
| **Execution** ([vm.rs](file:///mnt/Projects/Blaze/john/blaze/src/vm.rs)) | Rust-hosted bytecode VM with Python-like ergonomics | Cannot run without an OS/heap (impossible on Arduino Uno's 2 KB SRAM or as an OS kernel) |
| **Typechecker** ([typechecker.rs](file:///mnt/Projects/Blaze/john/blaze/src/typechecker.rs)) | "Strict but advisory" — emits warnings, falls back to `BlazeType::Any` | AOT native & bare-metal codegen cannot have unknown types (`Any`) or runtime type boxing |
| **Native Backend** ([codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs), [targets.rs](file:///mnt/Projects/Blaze/john/blaze/src/targets.rs)) | Transpiles a tiny subset (`def`, `if`/`while`/`for`, `return`, basic math, `print`/`len`/`range`) to C | Refuses classes, structs, pointers, slices, closures, modules, and bare-metal attributes |
| **Security** ([sandbox.rs](file:///mnt/Projects/Blaze/john/blaze/src/sandbox.rs)) | Capability-based VM sandbox (`Files`, `Network`, `Processes`, `Ffi`, `Threads`, `Gui`, `Environment`, `Stdin`) + resource limits | Enforced only inside the VM; not yet enforced at package/native-build level |
| **Tooling** ([fmt.rs](file:///mnt/Projects/Blaze/john/blaze/src/fmt.rs), [bpm.rs](file:///mnt/Projects/Blaze/john/blaze/src/bpm.rs), [lsp/](file:///mnt/Projects/Blaze/john/blaze/lsp)) | Formatter, package manager, and LSP exist | Needs unified CLI workflow (`new`, `build`, `test`, `fmt`, `doc`) and compiler-grade error diagnostics |

---

## 2. Core Architectural Decisions (Lock These In Before Building)

Attempting to force one runtime to do everything will fail. Blaze must adopt a **"One Frontend, Two Execution Tiers"** architecture:

### Decision A: Native-AOT-First, VM for Instant Scripting
- **Bytecode VM (`blaze run` / REPL):** Stays for instant prototyping, scripting, and sandboxed embedded plugins.
- **Native AOT (`blaze build`):** Becomes the primary production compiler. Every feature added to Blaze must have a clear compilation story for AOT, not just the VM.

### Decision B: Upgrade C11/C23 Lowering First (Before LLVM/Cranelift)
- Rather than building an LLVM or Cranelift backend from scratch right away, **expand [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs) to emit clean, freestanding C11/C23**.
- **Why:** A single C backend immediately unlocks:
  - **Arduino / Embedded:** `avr-gcc`, `arm-none-eabi-gcc`, `xtensa-esp32-elf-gcc`
  - **OS Kernels:** `x86_64-elf-gcc` / `clang -ffreestanding -nostdlib`
  - **WebAssembly:** `clang --target=wasm32` / `emcc`
  - **Desktop & Servers:** `clang` / `gcc` / `msvc` with full `-O3` / LTO optimizations
- Once the language semantics stabilize, a direct Cranelift/LLVM backend can be added for faster debug compiles without changing any user code.

### Decision C: Hybrid Memory Model (No Tracing GC)
- A tracing garbage collector disqualifies a language from OS kernels, real-time drivers, and tiny microcontrollers.
- **Hosted Mode (Default):** **ARC (Automatic Reference Counting) + Value Types** (like Swift/Nim). Deterministic destruction, no stop-the-world pauses, high-level ergonomics.
- **Freestanding Mode (`@freestanding` / `#no_std`):** Zero runtime, zero implicit heap allocations. Stack, static memory, arenas, and explicit pointers only.

### Decision D: Tiered Type Strictness
- Keep `BlazeType::Any` and dynamic convenience for quick VM scripts.
- Add **`@strict` / `@freestanding`** (and require it for `blaze build`): `Any` is forbidden, all types and struct layouts are resolved at compile time, and type errors are hard compile errors.

### Decision E: Security as a First-Class Language Feature
- **Memory safety by default:** Bounds-checked slices (`[]T`), non-null types by default (`T?` for optional), explicit `unsafe { ... }` blocks required for raw pointer dereferencing, `volatile` MMIO, and inline assembly.
- **Capability-based permissions:** Extend [sandbox.rs](file:///mnt/Projects/Blaze/john/blaze/src/sandbox.rs) capabilities to **package manifests** in [bpm.rs](file:///mnt/Projects/Blaze/john/blaze/src/bpm.rs) — e.g., a math library cannot silently access `Network` or `Files` without explicit user approval.

---

## 3. Five-Phase Action Plan

### Phase 1: Static Type Core & Low-Level Primitives
**Objective:** Give the typechecker and AST everything needed to represent real memory layouts without breaking existing VM tests.

- [x] **Fixed-Width & Pointer Types** ([ast.rs](file:///mnt/Projects/Blaze/john/blaze/src/ast.rs), [parser.rs](file:///mnt/Projects/Blaze/john/blaze/src/parser.rs), [typechecker.rs](file:///mnt/Projects/Blaze/john/blaze/src/typechecker.rs)):
  - Add `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `usize`, `isize`, `f32`, `f64`, `bool`.
  - Add fixed arrays (`[T; N]`), fat-pointer slices (`[]T`), and raw pointers (`*T`, `*mut T` usable only inside `unsafe`).
- [x] **Value Structs & Tagged Unions (Enums):**
  - Distinguish heap-allocated classes from zero-overhead value `struct`s and `enum`s with deterministic memory layout.
- [x] **Strict / Freestanding Checking Mode:**
  - Reject `BlazeType::Any` and dynamic dispatch when compiling in `@strict` or `@freestanding` mode.
- [x] **`unsafe` Block Enforcement:**
  - Require `unsafe { ... }` for raw pointer arithmetic/deref, `volatile_read`/`volatile_write`, `outb`/`inb`, and inline `asm`.

**Verification Gate 1:** All existing VM tests pass, plus new typechecker tests verifying strict layout/type inference and `unsafe` boundary checks. *(Passed)*

---

### Phase 2: Universal Native & Bare-Metal Backend (Arduino + OS Kernel)
**Objective:** Upgrade [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs) and [targets.rs](file:///mnt/Projects/Blaze/john/blaze/src/targets.rs) from a toy subset to a real freestanding systems compiler.

- [x] **Full Lowering in `codegen.rs`:**
  - Lower structs (with methods), enums (with `match`), slices (`[]T`), fixed arrays (`[T; N]`), `break`/`continue`, bitwise ops (`&`, `|`, `^`, `<<`, `>>`), and `unsafe` pointer ops to clean C11 *(multi-file `import` in freestanding remains pending)*.
- [x] **Bare-Metal Attributes:**
  - `@packed`, `@align(N)`, `@section(".text.boot")`, `@interrupt`, `@export("symbol")`, `@wasm_export(...)`, `volatile_read`/`volatile_write`, `outb`/`inb`, and inline `asm(...)`.
- [x] **Target Profiles & Linker Integration in `targets.rs`:**
  - `blaze build --target native` (host OS binary)
  - `blaze build --target avr-arduino` (invokes `avr-gcc` + `avr-objcopy`, supports flashing via `avrdude`)
  - `blaze build --target x86_64-kernel` / `riscv64-kernel` (invokes cross-compiler or host `gcc`+`ld` with `-ffreestanding -nostdlib` and `--linker` / `-T linker.ld`)

**Verification Gates 2 (Proof-of-Life):**
1. **Arduino Gate:** [arduino_blink.bl](file:///mnt/Projects/Blaze/john/blaze/examples/freestanding/arduino_blink.bl) compiles cleanly to freestanding C11 under `gcc -std=c11 -ffreestanding -Wall -Wextra -Werror` (`avr-gcc` not installed on this host).
2. **OS Kernel Gate:** 64-bit Blaze kernel ([qemu_kernel.bl](file:///mnt/Projects/Blaze/john/blaze/examples/freestanding/qemu_kernel.bl)) compiles with `blaze build --target x86_64-kernel --linker` and boots in `qemu-system-x86_64`, writing `BLAZE_OS_64: OK` over COM1 serial. *(Passed)*

---

### Phase 3: Hosted Runtime, Concurrency, C-Interop & Security
**Objective:** Make Blaze effortless and blazingly fast for servers, CLIs, and security-critical applications.

- [x] **ARC Runtime for Hosted Mode:**
  - Implement reference-counted strings, bytes, dynamic lists, maps, slices, exceptions, and classes in [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs) + [c_shims.rs](file:///mnt/Projects/Blaze/john/blaze/src/c_shims.rs) so high-level Blaze compiles natively without a VM.
- [x] **Native Async & Structured Concurrency** ([aio.rs](file:///mnt/Projects/Blaze/john/blaze/src/aio.rs), [c_shims.rs](file:///mnt/Projects/Blaze/john/blaze/src/c_shims.rs)):
  - Compile `async`/`await`, channels, and non-blocking TCP sockets to native state machines backed by OS `poll(2)` event loops.
- [x] **Zero-Boilerplate C Interop** ([ffi.rs](file:///mnt/Projects/Blaze/john/blaze/src/ffi.rs), [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs)):
  - Direct C header inclusion (`c_import("...")` / `extern def` / `link("...")`) plus bounds-checked FFI byte buffers and multi-arg dynamic dispatch.
- [x] **Security Hardening:**
  - Constant-time crypto primitives in stdlib (building on `sha2`/`hmac` already in [Cargo.toml](file:///mnt/Projects/Blaze/john/blaze/Cargo.toml)).
  - Package-level capability manifests (`blaze.json`) enforced in `blaze run` + SHA-256 `blaze.lock` verification in [bpm.rs](file:///mnt/Projects/Blaze/john/blaze/src/bpm.rs).

**Verification Gate 3:** A compiled, native, multi-connection async HTTP/JSON + SQLite server written in pure Blaze ([test_aio_http_sqlite.bl](file:///mnt/Projects/Blaze/john/blaze/tests/test_aio_http_sqlite.bl)), passing native AOT compilation and matching VM output in [c_backend.rs](file:///mnt/Projects/Blaze/john/blaze/tests/c_backend.rs). *(Passed)*

---

### Phase 4: Full-Stack Web (`wasm32` + Reactive UI)
**Objective:** Write frontend UI, backend APIs, and shared data models in one language.

- [x] **WebAssembly Target (`--target wasm32`):**
  - Emit `wasm32` binaries via native pure-Rust `.wasm` emitter + JS glue (or `clang --target=wasm32 -nostdlib` when C interop is used) with small binary sizes.
- [x] **Browser Bindings:**
  - Thin, typed bindings for DOM manipulation, Event Listeners, Fetch/WebSockets, and Canvas (`web.*`).
- [x] **Full-Stack Dev Workflow:**
  - Shared structs/validation between Blaze server and Blaze WASM client (`examples/web/`), with `blaze dev` for live rebuilds.

**Verification Gate 4:** An interactive web app (WASM frontend + Blaze backend) built and served from a single Blaze project.

---

### Phase 5: Developer Experience (What Makes People *Love* Blaze)
**Objective:** Make Blaze feel 10x smoother to use than C++, Rust, or Python.

- [x] **Human-First Compiler Diagnostics:**
  - Clear source spans, colorized diffs/carets, and actionable "did you mean / try this" hints on compiler errors.
- [x] **Rock-Solid LSP & Editor Support** ([lsp/](file:///mnt/Projects/Blaze/john/blaze/lsp), [vscode-blaze/](file:///mnt/Projects/Blaze/john/blaze/vscode-blaze)):
  - Instant type-on-hover (`textDocument/hover`), go-to-definition, auto-import completions, and inline diagnostics for both `@freestanding` and hosted code.
- [x] **Unified CLI:**
  - `blaze new` | `blaze run` (VM fast loop) | `blaze build --target ...` (Native AOT) | `blaze dev` | `blaze test` | `blaze fmt` | `blaze pkg`

---

## 4. Pre-Build Sanity Check: Traps to Avoid

1. **Don't try to shrink the VM onto Arduino.** Keep the VM for `blaze run`/REPL; use `@freestanding` AOT for embedded and OS dev.
2. **Don't write your own machine-code emitter or linker yet.** Using freestanding C11/C23 + `gcc`/`clang`/`lld` gives you battle-tested optimization and 100+ CPU architectures immediately.
3. **Don't break existing tests while evolving.** Every PR/change to `ast.rs`, `parser.rs`, or `typechecker.rs` must keep `cargo test` green.
4. **Don't add high-level sugar before core types work.** Nail fixed-width ints, structs, enums, slices, and pointers in Phase 1–2 first; everything else builds cleanly on top of them.
