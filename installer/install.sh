#!/usr/bin/env bash
set -euo pipefail

# Blaze one-line / offline cross-platform installer (Linux & macOS)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/MysticMoods/Blaze/master/installer/install.sh | bash
#   bash installer/install.sh --local-dist dist/v1.5.0 --minimal

BLAZE_REPO="${BLAZE_REPO:-MysticMoods/Blaze}"
BLAZE_HOME="${BLAZE_HOME:-$HOME/.blaze}"
VERSION=""
LOCAL_DIST=""
MODE="" # "", "minimal", "full"
WITH_NATIVE=0
WITH_EDITOR=0
WITH_BOOK=0
ASSUME_YES=0

usage() {
    cat <<'EOF'
Blaze Toolchain Installer

Options:
  --version <ver>     Install a specific Blaze version (default: latest release)
  --local-dist <dir>  Install from a local dist directory instead of GitHub Releases
  --minimal           Install core binary + stdlib only (no optional add-ons)
  --full              Install core + native toolchain check + editor + textbook
  --with-native       Check / install C compiler & SQLite development headers
  --with-editor       Install VS Code / Antigravity extension (.vsix) if detected
  --with-book         Install Blaze Textbook PDF into ~/.blaze/docs/
  -y, --yes           Non-interactive; accept package manager installs when prompted
  -h, --help          Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version) VERSION="${2:?missing version}"; shift 2 ;;
        --local-dist) LOCAL_DIST="${2:?missing directory}"; shift 2 ;;
        --minimal) MODE="minimal"; shift ;;
        --full)
            MODE="full"
            WITH_NATIVE=1
            WITH_EDITOR=1
            WITH_BOOK=1
            shift
            ;;
        --with-native) WITH_NATIVE=1; shift ;;
        --with-editor) WITH_EDITOR=1; shift ;;
        --with-book) WITH_BOOK=1; shift ;;
        -y|--yes) ASSUME_YES=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

detect_triple() {
    local os arch
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$os/$arch" in
        Linux/x86_64|Linux/amd64) echo "x86_64-unknown-linux-gnu" ;;
        Linux/aarch64|Linux/arm64) echo "aarch64-unknown-linux-gnu" ;;
        Darwin/x86_64) echo "x86_64-apple-darwin" ;;
        Darwin/arm64|Darwin/aarch64) echo "aarch64-apple-darwin" ;;
        *)
            echo "Unsupported OS/architecture: $os/$arch" >&2
            exit 1
            ;;
    esac
}

fetch_text() {
    local url="$1"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO- "$url"
    else
        echo "Error: curl or wget is required." >&2
        exit 1
    fi
}

fetch_file() {
    local url="$1" out="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fL --progress-bar "$url" -o "$out"
    elif command -v wget >/dev/null 2>&1; then
        wget -q "$url" -O "$out"
    else
        echo "Error: curl or wget is required." >&2
        exit 1
    fi
}

verify_sha256() {
    local file="$1" sums_file="$2"
    local base expected actual
    base="$(basename "$file")"
    expected="$(awk -v target="$base" '{
        fname=$2; sub(/^\*/, "", fname);
        n=split(fname, parts, "/");
        if (parts[n] == target) { print tolower($1); exit }
    }' "$sums_file")"
    if [[ -z "$expected" ]]; then
        echo "Error: SHA256SUMS.txt does not contain an entry for $base" >&2
        exit 1
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file" | awk '{print tolower($1)}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$file" | awk '{print tolower($1)}')"
    else
        echo "Error: sha256sum or shasum is required for integrity verification." >&2
        exit 1
    fi
    if [[ "$actual" != "$expected" ]]; then
        echo "SHA-256 verification failed for $base!" >&2
        echo "  Expected: $expected" >&2
        echo "  Actual:   $actual" >&2
        exit 1
    fi
    echo "  [ok] SHA-256 verified: $base"
}

if [[ -z "$MODE" && "$WITH_NATIVE" -eq 0 && "$WITH_EDITOR" -eq 0 && "$WITH_BOOK" -eq 0 ]]; then
    if [[ -t 0 && "$ASSUME_YES" -eq 0 ]]; then
        echo "Select optional components (core + stdlib is always installed):"
        read -r -p "  Verify/install Native AOT C compiler & SQLite? [y/N] " ans
        [[ "$ans" =~ ^[Yy] ]] && WITH_NATIVE=1
        read -r -p "  Install VS Code / Antigravity extension (.vsix)? [y/N] " ans
        [[ "$ans" =~ ^[Yy] ]] && WITH_EDITOR=1
        read -r -p "  Download Blaze Textbook PDF (~/.blaze/docs/)? [y/N] " ans
        [[ "$ans" =~ ^[Yy] ]] && WITH_BOOK=1
    fi
fi

TRIPLE="$(detect_triple)"

if [[ -z "$VERSION" ]]; then
    if [[ -n "$LOCAL_DIST" ]]; then
        for f in "$LOCAL_DIST"/blaze-v*-*.tar.gz; do
            if [[ -f "$f" ]]; then
                VERSION="$(basename "$f" | sed -E 's/^blaze-v([0-9]+\.[0-9]+\.[0-9]+)-.*/\1/')"
                break
            fi
        done
        VERSION="${VERSION:-1.5.0}"
    else
        VERSION="$(fetch_text "https://api.github.com/repos/$BLAZE_REPO/releases/latest" 2>/dev/null \
            | sed -nE 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v?([^"]+)".*/\1/p' | head -n1 || true)"
        if [[ -z "$VERSION" ]]; then
            VERSION="$(fetch_text "https://api.github.com/repos/$BLAZE_REPO/tags" 2>/dev/null \
                | sed -nE 's/.*"name"[[:space:]]*:[[:space:]]*"v?([^"]+)".*/\1/p' | head -n1 || true)"
        fi
        VERSION="${VERSION:-1.5.0}"
    fi
fi

ARCHIVE_NAME="blaze-v${VERSION}-${TRIPLE}.tar.gz"
STAGING="$(mktemp -d "${TMPDIR:-/tmp}/blaze-install.XXXXXX")"
trap 'rm -rf "$STAGING"' EXIT

echo "Installing Blaze v${VERSION} (${TRIPLE}) -> ${BLAZE_HOME}"

obtain_asset() {
    local name="$1" dest="$2"
    if [[ -n "$LOCAL_DIST" ]]; then
        local src="${LOCAL_DIST%/}/${name}"
        if [[ ! -f "$src" ]]; then
            echo "Error: missing local dist asset: $src" >&2
            return 1
        fi
        cp "$src" "$dest"
    else
        fetch_file "https://github.com/${BLAZE_REPO}/releases/download/v${VERSION}/${name}" "$dest"
    fi
}

obtain_asset "SHA256SUMS.txt" "${STAGING}/SHA256SUMS.txt"
obtain_asset "${ARCHIVE_NAME}" "${STAGING}/${ARCHIVE_NAME}"
verify_sha256 "${STAGING}/${ARCHIVE_NAME}" "${STAGING}/SHA256SUMS.txt"

EXTRACT_DIR="${STAGING}/extracted"
mkdir -p "$EXTRACT_DIR"
tar -xzf "${STAGING}/${ARCHIVE_NAME}" -C "$EXTRACT_DIR"

SRC_ROOT="$EXTRACT_DIR"
if [[ ! -f "${SRC_ROOT}/blaze" && ! -f "${SRC_ROOT}/bin/blaze" ]]; then
    for sub in "$EXTRACT_DIR"/*; do
        if [[ -d "$sub" && ( -f "${sub}/blaze" || -f "${sub}/bin/blaze" ) ]]; then
            SRC_ROOT="$sub"
            break
        fi
    done
fi

SRC_BLAZE="${SRC_ROOT}/blaze"
[[ -f "${SRC_ROOT}/bin/blaze" ]] && SRC_BLAZE="${SRC_ROOT}/bin/blaze"
SRC_BLAZEW="${SRC_ROOT}/blazew"
[[ -f "${SRC_ROOT}/bin/blazew" ]] && SRC_BLAZEW="${SRC_ROOT}/bin/blazew"

if [[ ! -f "$SRC_BLAZE" ]]; then
    echo "Error: extracted archive did not contain 'blaze' executable." >&2
    exit 1
fi

mkdir -p "${BLAZE_HOME}/bin" "${BLAZE_HOME}/stdlib" "${BLAZE_HOME}/packages" "${BLAZE_HOME}/docs"
cp "$SRC_BLAZE" "${BLAZE_HOME}/bin/blaze"
chmod +x "${BLAZE_HOME}/bin/blaze"
if [[ -f "$SRC_BLAZEW" ]]; then
    cp "$SRC_BLAZEW" "${BLAZE_HOME}/bin/blazew"
    chmod +x "${BLAZE_HOME}/bin/blazew"
fi
if [[ -d "${SRC_ROOT}/stdlib" ]]; then
    rm -rf "${BLAZE_HOME}/stdlib.new"
    cp -R "${SRC_ROOT}/stdlib" "${BLAZE_HOME}/stdlib.new"
    rm -rf "${BLAZE_HOME}/stdlib"
    mv "${BLAZE_HOME}/stdlib.new" "${BLAZE_HOME}/stdlib"
fi
echo "  [ok] Installed core binary + stdlib into ${BLAZE_HOME}"

PATH_LINE='export PATH="$HOME/.blaze/bin:$PATH"'
add_path_profile() {
    local rc="$1"
    if [[ -f "$rc" ]]; then
        if ! grep -Fq '.blaze/bin' "$rc"; then
            printf '\n# Blaze programming language toolchain\n%s\n' "$PATH_LINE" >> "$rc"
        fi
    fi
}
touch "${HOME}/.profile"
add_path_profile "${HOME}/.profile"
add_path_profile "${HOME}/.bashrc"
add_path_profile "${HOME}/.zshrc"
export PATH="${BLAZE_HOME}/bin:${PATH}"

COMPONENTS_JSON='"core"'

if [[ "$WITH_NATIVE" -eq 1 ]]; then
    CC_OK=0
    command -v gcc >/dev/null 2>&1 || command -v clang >/dev/null 2>&1 && CC_OK=1
    if [[ "$CC_OK" -eq 1 ]]; then
        echo "  [ok] Native C compiler detected ($(command -v gcc || command -v clang))"
        COMPONENTS_JSON="${COMPONENTS_JSON}, \"native-toolchain\""
    else
        echo "  [!] Native C compiler (gcc/clang) not found."
        DO_INSTALL_NATIVE=0
        if [[ "$ASSUME_YES" -eq 1 ]]; then
            DO_INSTALL_NATIVE=1
        elif [[ -t 0 ]]; then
            read -r -p "      Install native toolchain via system package manager? [y/N] " ans
            [[ "$ans" =~ ^[Yy] ]] && DO_INSTALL_NATIVE=1
        fi
        if [[ "$DO_INSTALL_NATIVE" -eq 1 ]]; then
            if command -v apt-get >/dev/null 2>&1; then
                sudo apt-get update && sudo apt-get install -y gcc libsqlite3-dev && COMPONENTS_JSON="${COMPONENTS_JSON}, \"native-toolchain\""
            elif command -v dnf >/dev/null 2>&1; then
                sudo dnf install -y gcc sqlite-devel && COMPONENTS_JSON="${COMPONENTS_JSON}, \"native-toolchain\""
            elif command -v pacman >/dev/null 2>&1; then
                sudo pacman -S --noconfirm gcc sqlite && COMPONENTS_JSON="${COMPONENTS_JSON}, \"native-toolchain\""
            elif command -v brew >/dev/null 2>&1; then
                brew install sqlite && COMPONENTS_JSON="${COMPONENTS_JSON}, \"native-toolchain\""
            fi
        fi
    fi
fi

if [[ "$WITH_BOOK" -eq 1 ]]; then
    PDF_NAME="Blaze-v${VERSION}-Textbook.pdf"
    if obtain_asset "$PDF_NAME" "${STAGING}/${PDF_NAME}"; then
        verify_sha256 "${STAGING}/${PDF_NAME}" "${STAGING}/SHA256SUMS.txt"
        cp "${STAGING}/${PDF_NAME}" "${BLAZE_HOME}/docs/${PDF_NAME}"
        COMPONENTS_JSON="${COMPONENTS_JSON}, \"textbook\""
        echo "  [ok] Installed textbook to ${BLAZE_HOME}/docs/${PDF_NAME}"
    fi
fi

if [[ "$WITH_EDITOR" -eq 1 ]]; then
    VSIX_NAME="blaze-lang-${VERSION}.vsix"
    if obtain_asset "$VSIX_NAME" "${STAGING}/${VSIX_NAME}"; then
        verify_sha256 "${STAGING}/${VSIX_NAME}" "${STAGING}/SHA256SUMS.txt"
        mkdir -p "${BLAZE_HOME}/editor"
        cp "${STAGING}/${VSIX_NAME}" "${BLAZE_HOME}/editor/${VSIX_NAME}"
        INSTALLED_ED=0
        for ed in code antigravity antigravity-ide antigravity-ide-snap.antigravity-ide; do
            if command -v "$ed" >/dev/null 2>&1; then
                if "$ed" --install-extension "${BLAZE_HOME}/editor/${VSIX_NAME}" --force >/dev/null 2>&1; then
                    echo "  [ok] Installed ${VSIX_NAME} into ${ed}"
                    INSTALLED_ED=1
                fi
            fi
        done
        [[ "$INSTALLED_ED" -eq 0 ]] && echo "  [ok] Saved ${BLAZE_HOME}/editor/${VSIX_NAME} (install via Extensions -> Install from VSIX)"
        COMPONENTS_JSON="${COMPONENTS_JSON}, \"editor-extension\""
    fi
fi

INSTALLED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || echo 'unknown')"
SOURCE_DESC="github:${BLAZE_REPO}"
if [[ -n "$LOCAL_DIST" ]]; then
    ABS_DIST="$(cd "$LOCAL_DIST" 2>/dev/null && pwd || echo "$LOCAL_DIST")"
    SOURCE_DESC="local:${ABS_DIST}"
fi

cat > "${BLAZE_HOME}/manifest.json" <<EOF
{
  "version": "${VERSION}",
  "installed_at": "${INSTALLED_AT}",
  "source": "${SOURCE_DESC}",
  "components": [${COMPONENTS_JSON}],
  "packages": {}
}
EOF

echo ""
echo "Blaze v${VERSION} installed!"
"${BLAZE_HOME}/bin/blaze" --version
echo "Add ~/.blaze/bin to your current shell if needed: export PATH=\"\$HOME/.blaze/bin:\$PATH\""
