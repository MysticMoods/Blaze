# Council brief (2026-12-27)

## Ultimate goal (fixed; do not argue it down)
Blaze is ONE language where the same program gives the same, correct answer on all
four targets -- VM (`blaze run`), native C (`blaze compile host`), browser WASM
(`blaze compile wasm32`), RP2040 (`blaze compile rp2040`) -- runs fast everywhere,
and leaves no target behind. The owner rejected "pick one main backend": all four
are equal. Precise = one definition of every operation's meaning (Python's rules),
which every target obeys; a target that cannot support something (e.g. a dict with
no heap on RP2040) refuses it clearly at compile time, never gives a wrong answer.
Fast = known types run at C speed on every target; the VM does not get slower.
Measured = tests/conformance (429 programs) is the scoreboard.

## Agreed direction
A shared, typed Blaze IR between the typechecker and all four backends. Today each
backend lowers the AST on its own (src/compiler.rs -> VM bytecode, src/codegen.rs
-> C, src/wasm.rs, src/rp2040.rs), so each re-decides semantics. Proposed phases:
0 measure (done), 1 shared scalar core for C+WASM, 2 RP2040, 3 dynamic values, 4 VM last.

## Context
- Solo developer who vibe-codes; AI agents write the code. Token budget is tight,
  so plans must be incremental, each step leaving master green and tested.
- Read CLAUDE.md (architecture) and HANDOFF.md. The crate is at the repo root.
- Conformance tooling: tools/conformance/ (run.py, generate.py, README.md).
  Latest report: target/conformance/report.md. Cases: tests/conformance/.

## Phase-0 results (429 programs; expected output = VM's, hand-written ones = Python's rules)
| backend | pass | wrong | crash | refused |
| VM | 429 | 0 | 0 | 0 |
| C | 323 | 11 | 9 | 86 |
| WASM | 28 | 158 | 0 | 243 |
| RP2040 | 0 (compile-only) | - | - | 429 |
Findings:
1. WASM print(non-string) prints a blank line (passes an int as a string pointer):
   157 of 158 WASM wrong outputs.
2. i64 overflow: VM silently promotes to BigInt; C raises "Integer overflow" (7 crashes).
3. C print(a, f(x)) prints `a` before evaluating f(x); VM evaluates all args first.
4. C miscounts in a dict `counts[v] += 1` case; C renders nested strings unquoted
   and errors as `<Error object>`.
5. VM prints NaN where CPython prints nan (VM bug, enshrined in a generated .out).
6. Refusals -- RP2040: print 201, range(a,b,step) 75, strings 62. WASM: str() 75,
   79 opaque "Discriminant(N) not supported" messages, classes, min. C: match 21,
   := 19, >64-bit ints 17, min 12, keyword args 7.
7. Grammar footgun: `for v in xs:` without `{` silently makes only the next
   statement the loop body.

## Open questions for the council
A. When an `i64` overflows: promote to bigint (Python), raise an error, or wrap?
   And what is plain `int` on each target?
B. Order of work: quick fixes first (WASM print, NaN, C eval order) or IR first?
C. IR shape: level (SSA? stack? three-address?), how types/boxing appear, how a
   target declares what it cannot do, and whether the VM bytecode should come from it.
D. What does `print` / value-to-text mean on RP2040 (UART?) so tests can observe it?
E. The single biggest risk to the goal, and how to contain it.

## Output format (max ~500 words, plain English, no code dumps)
1. Your one-line recommendation.  2. Answers to A-E from your angle (skip ones
outside it).  3. The first 3 concrete steps, each small enough for one session,
naming files.  4. What you'd refuse to do and why.
Read source as needed to ground claims; cite file:line. Do NOT edit any files.
