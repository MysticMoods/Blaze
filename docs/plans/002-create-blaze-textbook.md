# 002: Create the Blaze Textbook
**Goal:** Build a complete, runnable-example textbook for the requested Blaze release, grounded in compiler, standard-library, and example sources.
**Done when:**
- [ ] `docs/book/README.md` links every beginner-to-advanced chapter and provides learning paths.
- [ ] All requested chapters and appendices teach verified syntax, include runnable examples, expected output, walkthroughs, and solved exercises.
- [ ] `tools/verify_book_examples.py` extracts every `blaze` fence and validates it using the selected test target and project stdlib.
- [ ] Every extracted example passes verification and the requested files are committed without including unrelated worktree changes.

## Approach
Use the compiler and library implementation as the authority, treating the cheatsheet and existing examples as guides rather than guarantees. Keep every `blaze` fence executable, use adjacent `<!-- test: ... -->` metadata for non-VM targets, and explain unavailable or target-limited features instead of inventing syntax. The checkout and installed binary currently identify as 1.3.0, so the intended release and validation binary must be resolved before writing.

## Steps
- [ ] 1. Resolve the release/source-of-truth mismatch and map each requested topic to implemented syntax and supported CLI targets (files: `john/blaze/docs/BLAZE_CHEATSHEET.md`, `john/blaze/src/`, `john/blaze/stdlib/`, `john/blaze/examples/`) → verify: documented compiler version, supported-target inventory.
- [ ] 2. Implement the fenced-example verification script and test it against a small temporary sample for each supported test mode (files: `tools/verify_book_examples.py`) → verify: each mode invokes the selected compiler command and reports failures with file and block locations.
- [ ] 3. Write foundations and data/library chapters with source-checked programs, outputs, explanations, exercises, and solutions (files: `docs/book/README.md`, `docs/book/01-*.md`–`10-*.md`) → verify: example verifier passes for these chapters.
- [ ] 4. Write runtime, strict typing, memory, async, networking, and multi-target chapters using only features supported by the resolved release (files: `docs/book/11-*.md`–`18-*.md`) → verify: example verifier passes for these chapters and target-specific examples compile for their stated target.
- [ ] 5. Write the capstone and error-reference appendices; finish the index, learning paths, and setup instructions (files: `docs/book/README.md`, `docs/book/appendix-*.md`) → verify: all fenced examples pass and links resolve.
- [ ] 6. Review the finished material, run the complete verification, and commit only the requested textbook and verifier files (files: `docs/book/`, `tools/verify_book_examples.py`) → verify: 100% of extracted examples pass; commit contains no unrelated files.

## Risks / open questions
- Repository Cargo metadata, the installed `/home/john/.cargo/bin/blaze`, and the cheatsheet say 1.3.0, not the requested 1.5.0. Writing a 1.5.0 book cannot be validated against a 1.3.0 compiler unless the correct source/binary is supplied or the requested version is corrected.
- Some topics in the requested outline may be unsupported, partial, or target-specific; examples must reflect actual compiler behavior.
- Build validation for native, wasm32, and RP2040 depends on locally available target toolchains.

## Out of scope
- Changing the language implementation, compiler version, or release metadata.
- Including pre-existing modified or untracked project files in the textbook commit.
