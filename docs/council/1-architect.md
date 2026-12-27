# IR architect

**Recommendation:** a typed IR: three-address, structured control flow, no SSA. Inference happens once; boxing and refusals are explicit. Roll out per function, with a fallback, so master stays green.

- **Today:** check_program returns () (typechecker.rs:215), so each backend re-infers types: wasm.rs:989 (int literals → I32), rp2040.rs:420 (Int/I64 → I32, **silent truncation**), and codegen.rs:2608/4217. There are four refusal styles; only C's allowlist with spans (codegen.rs:17-150) is good. Finding 3 is codegen.rs:5610; finding 1 is wasm.rs:1659.
- **C (shape):**
  - Three-address code fixes evaluation order once.
  - Structured If/Loop/Break suits WASM and C.
  - IR types: I8..U64, F32/F64, Bool, Str, pointer/array/slice/struct, `Int` (unbounded, kept separate from I64), `Dyn` (boxed). Each op is typed, and the type defines its meaning.
  - Explicit Box/Unbox only where Any meets a known type (box_c_expr at codegen.rs:1885 becomes C's implementation).
  - A per-target capability table with one shared refusal pass that carries spans. An emitter hitting an unsupported op is a bug and should panic.
  - The VM goes last: only at 429/429 and no slower.
- **A:** Int and I64 are distinct; Int ops carry promote-on-overflow; a target with no bigint refuses or raises; never wrap.
- **B:** IR first. WASM print and C eval order arrive through the first IR slice; fix VM NaN now.
- **E:** two half-pipelines forever. Contain with a per-function fallback, a "lowered via IR" count CI won't let drop, and deleting each old path once it is covered.
- **Steps:** 1 src/ir/{mod,lower}.rs, reusing typechecker `infer` (make it pub(crate)), with a test that lowers all 429 cases; 2 wasm.rs emits from the IR; 3 codegen.rs scalar functions from the IR, allowlists into the capability check; rp2040 refuses Int/I64 instead of truncating.
- **Refuse:** SSA/optimizer now; a big-bang rewrite; a VM-shaped stack IR; the VM first; any backend keeping its own inference.
