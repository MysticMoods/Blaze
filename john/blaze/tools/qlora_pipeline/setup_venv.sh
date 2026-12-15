#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VENV_DIR="${ROOT_DIR}/.venv-qlora"
CACHE_DIR="${ROOT_DIR}/.cache-qlora"
LLAMA_CPP_DIR="${ROOT_DIR}/tools/qlora_pipeline/.llama.cpp"

mkdir -p "${CACHE_DIR}/uv" "${CACHE_DIR}/hf" "${CACHE_DIR}/tmp"
export UV_CACHE_DIR="${CACHE_DIR}/uv"
export TMPDIR="${CACHE_DIR}/tmp"
# Keep hardlinks/copies off root `/` (3.9 GB free) and onto `/mnt/Projects`.
export UV_LINK_MODE=copy

echo "==> Creating isolated Stage 2C QLoRA environment in ${VENV_DIR}"
uv venv --python 3.12 "${VENV_DIR}"

echo "==> Installing PyTorch, QLoRA (peft/bitsandbytes/trl/transformers), and GGUF tools"
uv pip install --python "${VENV_DIR}/bin/python" \
  torch transformers peft bitsandbytes trl accelerate datasets sentencepiece protobuf gguf

echo "==> Cleaning uv wheel cache to keep disk usage minimal"
uv cache clean || true
rm -rf "${CACHE_DIR}/uv" "${CACHE_DIR}/tmp"

if [ ! -d "${LLAMA_CPP_DIR}" ]; then
  echo "==> Cloning llama.cpp (shallow) for HF -> GGUF Q4_K_M conversion"
  git clone --depth 1 https://github.com/ggerganov/llama.cpp "${LLAMA_CPP_DIR}"
fi

if command -v cmake >/dev/null 2>&1; then
  echo "==> Building llama-quantize for Q4_K_M GGUF export"
  cmake -S "${LLAMA_CPP_DIR}" -B "${LLAMA_CPP_DIR}/build" -DLLAMA_BUILD_TESTS=OFF -DLLAMA_CURL=OFF -DGGML_NATIVE=OFF
  cmake --build "${LLAMA_CPP_DIR}/build" --target llama-quantize -j"$(nproc)"
else
  echo "Note: cmake not found; train_qlora.py will fall back to q8_0 GGUF export."
fi

echo "==> Setup complete. Activate with: source ${VENV_DIR}/bin/activate"
