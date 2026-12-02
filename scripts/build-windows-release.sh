#!/usr/bin/env bash
# Reproducible, unsigned Windows viewer build (cross-compiled with mingw-w64).
#
# Same commit + same toolchain (rustc, mingw-w64)
# => byte-identical freedomdesk.exe. Prints its SHA-256.
#
# Why a fixed target directory: C dependencies (openh264, ring) could bake
# build paths into the binary, which --remap-path-prefix cannot rewrite
# (vendored OpenSSL did until 3 Dec 2026). Building at one fixed absolute path
# keeps the output identical across checkouts. Rust-side paths are remapped,
# so no home directory or user name ends up in the exe.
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
# No extra CFLAGS: release C code embeds no __FILE__ paths (checked).

cargo build --locked --release --target "$TARGET" -p freedomdesk
EXE="$TDIR/$TARGET/release/freedomdesk.exe"

# Portable exe: it may only import DLLs that ship with Windows 10/11.
# (A libstdc++-6.dll import slipped through until 3 Dec 2026.)
ALLOWED='^(advapi32|bcrypt|bcryptprimitives|combase|crypt32|dwmapi|gdi32|imm32|kernel32|msvcrt|ntdll|ole32|oleaut32|opengl32|shell32|shlwapi|user32|userenv|uxtheme|winmm|ws2_32|api-ms-win-[a-z0-9-]+)\.dll$'
BAD=$(x86_64-w64-mingw32-objdump -p "$EXE" | awk '/DLL Name:/{print tolower($3)}' | sort -u | grep -Ev "$ALLOWED" || true)
if [[ -n "$BAD" ]]; then
  echo "ERROR: freedomdesk.exe imports non-system DLLs:" >&2
  echo "$BAD" >&2
  exit 1
fi
mkdir -p "$OUT"
cp "$EXE" "$OUT/freedomdesk.exe"
( cd "$OUT" && sha256sum freedomdesk.exe | tee freedomdesk.exe.sha256 )
echo "rustc: $(rustc --version)"
echo "mingw: $(x86_64-w64-mingw32-gcc --version | head -1)"
