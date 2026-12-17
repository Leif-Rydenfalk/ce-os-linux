#!/usr/bin/env bash
# Reproducible cross-compile of native Windows 10/11 x86_64 binaries from Linux:
#   - ce-os-windows.exe  (Native iced Win11 Fluent Light-Theme + System Tray + Corner Island)
#   - ce-net-setup.exe   (1-click pure-Rust Ed25519 joiner & CEPAYLOAD USB-C setup)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="${1:-$APP_DIR/dist}"
TARGET="x86_64-pc-windows-gnu"
CARGO_TARGET="${CARGO_TARGET_DIR:-/tmp/cargo-ce-win}"

command -v cargo >/dev/null 2>&1 || { echo "error: cargo not found" >&2; exit 1; }
command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 || {
  echo "error: x86_64-w64-mingw32-gcc not found (install mingw-w64)" >&2
  exit 1
}
rustup target list --installed | grep -qx "$TARGET" || {
  echo "error: rustup target $TARGET not installed (run: rustup target add $TARGET)" >&2
  exit 1
}

echo "[build-windows] Building lean ce-net-setup.exe (zero-GUI pure Rust) for $TARGET..."
(
  cd "$APP_DIR"
  CARGO_TARGET_DIR="$CARGO_TARGET" \
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" \
  CARGO_INCREMENTAL=0 \
    cargo build --release --target "$TARGET" --no-default-features --bin ce-net-setup
)

echo "[build-windows] Building native iced GUI ce-os-windows.exe for $TARGET..."
(
  cd "$APP_DIR"
  CARGO_TARGET_DIR="$CARGO_TARGET" \
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" \
  CARGO_INCREMENTAL=0 \
    cargo build --release --target "$TARGET" --features gui --bin ce-os-windows
)

mkdir -p "$OUT_DIR"
cp "$CARGO_TARGET/$TARGET/release/ce-os-windows.exe" "$OUT_DIR/ce-os-windows.exe"
cp "$CARGO_TARGET/$TARGET/release/ce-net-setup.exe" "$OUT_DIR/ce-net-setup.exe"
cp "$APP_DIR/scripts/join-windows.ps1" "$OUT_DIR/join-windows.ps1"

if command -v x86_64-w64-mingw32-strip >/dev/null 2>&1; then
  x86_64-w64-mingw32-strip --strip-unneeded "$OUT_DIR/ce-os-windows.exe" "$OUT_DIR/ce-net-setup.exe" || true
fi

(
  cd "$OUT_DIR"
  sha256sum ce-os-windows.exe ce-net-setup.exe join-windows.ps1 > SHA256SUMS
)

echo "[build-windows] Built and verified PE32+ x86-64 binaries:"
file "$OUT_DIR/ce-os-windows.exe" "$OUT_DIR/ce-net-setup.exe"
ls -lh "$OUT_DIR/ce-os-windows.exe" "$OUT_DIR/ce-net-setup.exe" "$OUT_DIR/SHA256SUMS"
cat "$OUT_DIR/SHA256SUMS"
