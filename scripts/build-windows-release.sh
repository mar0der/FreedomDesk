#!/usr/bin/env bash
# Reproducible, unsigned Windows viewer build (cross-compiled with mingw-w64).
#
# Same commit + same toolchain (rustc, mingw-w64, perl for vendored OpenSSL)
# => byte-identical freedomdesk.exe. Prints its SHA-256.
#
# Why a fixed target directory: vendored OpenSSL compiles its install paths
# (OPENSSLDIR etc.) into the binary as C strings, which --remap-path-prefix
# cannot rewrite. Building at one fixed absolute path keeps them identical
# across machines and checkouts. Rust-side paths are remapped as well, so no
# home directory or user name ends up in the exe.
#
# Usage: scripts/build-windows-release.sh [--clean]
#   FD_WIN_TARGET_DIR  build dir (default /tmp/freedomdesk-win-release)
#   FD_WIN_OUT         where to copy the exe (default dist/windows/)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"
TARGET=x86_64-pc-windows-gnu
TDIR="${FD_WIN_TARGET_DIR:-/tmp/freedomdesk-win-release}"
OUT="${FD_WIN_OUT:-$ROOT/dist/windows}"
[[ "${1:-}" == "--clean" ]] && rm -rf "$TDIR"

CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-$HOME/.rustup}"
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct 2>/dev/null || echo 0)"
export CARGO_TARGET_DIR="$TDIR"
# Fat LTO for the shipped exe only (-4% size vs the workspace's thin LTO;
# Linux dev release builds keep thin LTO for faster links).
export CARGO_PROFILE_RELEASE_LTO=fat
# Remap, most specific first: target dir, workspace, cargo registry/git, rustup.
export RUSTFLAGS="${RUSTFLAGS:-} \
  --remap-path-prefix=$TDIR=/build/target \
  --remap-path-prefix=$ROOT=/build/src \
  --remap-path-prefix=$CARGO_HOME_DIR=/cargo \
  --remap-path-prefix=$RUSTUP_HOME_DIR=/rustup"
# No extra CFLAGS on purpose: OpenSSL stores its full compiler command line
# in the binary ("compiler: ..."), so path-mapping flags would themselves
# leak local paths. Release C code embeds no __FILE__ paths.

cargo build --locked --release --target "$TARGET" -p freedomdesk --features vendored-openssl
EXE="$TDIR/$TARGET/release/freedomdesk.exe"
mkdir -p "$OUT"
cp "$EXE" "$OUT/freedomdesk.exe"
( cd "$OUT" && sha256sum freedomdesk.exe | tee freedomdesk.exe.sha256 )
echo "rustc: $(rustc --version)"
echo "mingw: $(x86_64-w64-mingw32-gcc --version | head -1)"
