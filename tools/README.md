# Blaze Developer Tools

Utilities supporting textbook verification, PDF publishing, performance profiling, platform checks, and local model fine-tuning.

## Textbook & Verification

- **[verify_book_examples.py](verify_book_examples.py)**: Extracts every fenced `blaze` code block (including multi-file projects) across [../docs/book/](../docs/book/README.md) and runs `blaze run`, `blaze check`, `blaze build --target native`, `--target wasm32`, or `--target rp2040`.
- **[generate_book_diagrams.py](generate_book_diagrams.py)**: Deterministically generates the 9 architectural SVGs embedded in `docs/book/assets/`.
- **[build_book_pdf.py](build_book_pdf.py)**: Builds `docs/book/Blaze-v1.5.0-Textbook.pdf` via Markdown + Pygments + headless Chrome.

```bash
BLAZE_PATH="$PWD/stdlib" python3 tools/verify_book_examples.py
```

## Profiling & Diagnostics

- **[icount.py](icount.py)** / **[icount.c](icount.c)**: Instruction counting & VM dispatch profiling utilities.
- **[profile.py](profile.py)**: Hot-path profiler for `blaze` bytecode execution and Rust compiler internals.
- **[check-windows.sh](check-windows.sh)**: Cross-compilation smoke check targeting Windows MinGW toolchains.

## QLoRA & Stdlib Synthesis Pipeline ([qlora_pipeline/](qlora_pipeline/))

- **4-Gate Synthesizer (`synthesize.py`, `verifier.py`, `seeds.py`)**: Synthesizes `# @strict` Blaze programs via local Ollama and rejects anything failing `blaze fmt` → `blaze check` → `blaze run` → Native ASan/LSan (`0` leaks), capturing diagnostic repair pairs.
- **Training & Stdlib Automation (`setup_venv.sh`, `train_qlora.py`, `implement_core10.py`)**: Isolated 4 GB VRAM QLoRA trainer + `Q4_K_M` GGUF exporter (`blaze-coder`) and Core 10 module test runner.
