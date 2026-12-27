# Backend conformance

Do the four backends (VM, C, WASM, RP2040) agree? Phase 0 of the shared-IR plan:
measure the gap before closing it.

```bash
# Compare every case on every backend. Short summary; details in target/conformance/report.md
uv run --no-project tools/conformance/run.py
uv run --no-project tools/conformance/run.py -k floor --show

# Let a local Ollama model write more cases (free; runs as long as you like)
uv run --no-project tools/conformance/generate.py --hours 3
uv run --no-project tools/conformance/generate.py --count 100 --model qwen2.5-coder:7b --tier core
```

- `tests/conformance/*.bl` + `.out`: hand-written cases. The `.out` is the
  *correct* answer, written by hand from Python's rules, not copied from Blaze.
- `tests/conformance/generated/`: cases from the local model. Each one ran
  cleanly on the VM, and its `.out` is the **VM's** output, so a VM bug would be
  enshrined. Skim new ones before committing them.
- Case shape: put the work in `def main() -> i64 { ... return 0 }` and end the
  file with a bare `main()` line. The runner exports `main` for WASM itself.
- **The ratchet:** `run.py --check` fails if any case that passed in
  `tests/conformance/baseline.json` no longer does; CI runs it on Linux. After a
  fix that makes cases pass, run `run.py --baseline` and commit the new file.
- **Spec cases** are the hand-written ones in `tests/conformance/` itself: their
  `.out` follows Python's rules. Never regenerate them from the VM.
- RP2040 firmware cannot run on a PC, so that column only says whether it compiles.
