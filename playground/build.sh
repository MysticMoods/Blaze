#!/bin/sh
# Build the playground's .wasm, small: LTO, size-optimised, symbols stripped.
# Output: target/wasm32-unknown-unknown/release/blaze_playground.wasm
# Needs: rustup target add wasm32-unknown-unknown
set -e
cd "$(dirname "$0")/.."
CARGO_PROFILE_RELEASE_LTO=true \
CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
CARGO_PROFILE_RELEASE_STRIP=true \
  cargo build -p blaze-playground --release --target wasm32-unknown-unknown
