#!/bin/sh
# Type-check the whole crate for Windows from Linux or macOS.
#
#     tools/check-windows.sh            # from repository root
#
# The Windows-only code (the IDLE editor, `tkinter`, `blazew`) is behind
# `#[cfg(windows)]`, so no Linux build ever compiles it. This checks it — and
# everything else — as `cargo check --target x86_64-pc-windows-gnu` with
# warnings as errors, which is what CI's Windows job builds.
#
# Two things stand in the way on a non-Windows host, and neither needs root:
#
# - Build scripts compile a little C (`stacker`, bundled SQLite, `ring`), so a
#   Windows C compiler is needed. Zig ships one in a single tarball; it is
#   downloaded once into $BLAZE_TOOLS_CACHE (default ~/.cache/blaze-tools).
# - `build.rs` embeds the icon with `windres`. A check never links, so a stub
#   that creates an empty object file is enough.
#
# This is a *type check*: it proves the code compiles for Windows, not that the
# result runs. Nothing is installed outside the cache directory, and the
# toolchain gains only the `x86_64-pc-windows-gnu` target's standard library.
set -eu

CACHE="${BLAZE_TOOLS_CACHE:-$HOME/.cache/blaze-tools}"
ZIG_VERSION=0.13.0
ZIG_DIR="$CACHE/zig-$ZIG_VERSION"
SHIMS="$CACHE/windows-shims"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) ZIG_ARCHIVE="zig-linux-x86_64-$ZIG_VERSION" ;;
  Linux-aarch64) ZIG_ARCHIVE="zig-linux-aarch64-$ZIG_VERSION" ;;
  Darwin-x86_64) ZIG_ARCHIVE="zig-macos-x86_64-$ZIG_VERSION" ;;
  Darwin-arm64) ZIG_ARCHIVE="zig-macos-aarch64-$ZIG_VERSION" ;;
  *) echo "check-windows: no Zig build known for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

if [ ! -x "$ZIG_DIR/zig" ]; then
  echo "check-windows: downloading Zig $ZIG_VERSION into $ZIG_DIR" >&2
  mkdir -p "$ZIG_DIR"
  curl -sSL "https://ziglang.org/download/$ZIG_VERSION/$ZIG_ARCHIVE.tar.xz" \
    | tar -xJ -C "$ZIG_DIR" --strip-components=1
fi

mkdir -p "$SHIMS"
# cc-rs passes Rust's target triple; Zig spells it without the vendor.
cat > "$SHIMS/cc" <<EOF
#!/bin/sh
for a; do
  shift
  case "\$a" in --target=x86_64-pc-windows-gnu) a=--target=x86_64-windows-gnu ;; esac
  set -- "\$@" "\$a"
done
exec "$ZIG_DIR/zig" cc "\$@"
EOF
printf '#!/bin/sh\nexec "%s/zig" ar "$@"\n' "$ZIG_DIR" > "$SHIMS/ar"
printf '#!/bin/sh\n# Checking only: nothing links, so the resource object is empty.\nfor last; do :; done\n: > "$last"\n' > "$SHIMS/windres"
chmod +x "$SHIMS/cc" "$SHIMS/ar" "$SHIMS/windres"

rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true

PATH="$SHIMS:$PATH" \
CC_x86_64_pc_windows_gnu="$SHIMS/cc" \
AR_x86_64_pc_windows_gnu="$SHIMS/ar" \
RUSTFLAGS="-D warnings" \
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/windows-check" \
  cargo check --target x86_64-pc-windows-gnu --workspace --all-targets "$@"
