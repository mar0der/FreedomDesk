#!/usr/bin/env bash
# Build the Rust viewer core for iOS and pack it as ios/build/FreedomDeskCore.xcframework.
# Needs macOS with Xcode and rustup. Usage: build-core.sh [--intel-sim]
set -euo pipefail

ios=$(cd "$(dirname "$0")/.." && pwd)
root=$(dirname "$ios")
out="$ios/build"
lib=libfd_viewer_core.a

intel_sim=0
case "${1:-}" in
  "") ;;
  --intel-sim) intel_sim=1 ;;
  *) echo "usage: $0 [--intel-sim]" >&2; exit 2 ;;
esac

[ "$(uname)" = Darwin ] || { echo "error: needs macOS with Xcode (the iOS SDK)" >&2; exit 1; }
# Xcode or a GUI shell may not have cargo in PATH.
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "error: cargo not found; install Rust from https://rustup.rs" >&2; exit 1; }
xcrun --sdk iphoneos --show-sdk-path >/dev/null || {
  echo "error: no iOS SDK; install Xcode and run: sudo xcode-select -s /Applications/Xcode.app" >&2; exit 1; }

targets=(aarch64-apple-ios aarch64-apple-ios-sim)
[ $intel_sim = 1 ] && targets+=(x86_64-apple-ios)
rustup target add "${targets[@]}"

# Keep in sync with deploymentTarget in project.yml.
export IPHONEOS_DEPLOYMENT_TARGET=17.0
# The workspace release profile aborts on panic; the C ABI catches panics instead, which needs unwinding.
export CARGO_PROFILE_RELEASE_PANIC=unwind
# Never inherit an SDK from an enclosing Xcode build: cc-rs picks the right one per target.
unset SDKROOT

target_dir="$root/target"
args=()
for t in "${targets[@]}"; do args+=(--target "$t"); done
cargo build --manifest-path "$root/Cargo.toml" --target-dir "$target_dir" \
  -p fd-viewer-core --lib --release --locked "${args[@]}"

rm -rf "$out/headers" "$out/sim" "$out/FreedomDeskCore.xcframework"
mkdir -p "$out/headers" "$out/sim"
cp "$root/crates/fd-viewer-core/include/freedomdesk.h" "$ios/Core/module.modulemap" "$out/headers/"

sim=("$target_dir/aarch64-apple-ios-sim/release/$lib")
[ $intel_sim = 1 ] && sim+=("$target_dir/x86_64-apple-ios/release/$lib")
lipo -create "${sim[@]}" -output "$out/sim/$lib"

xcodebuild -create-xcframework \
  -library "$target_dir/aarch64-apple-ios/release/$lib" -headers "$out/headers" \
  -library "$out/sim/$lib" -headers "$out/headers" \
  -output "$out/FreedomDeskCore.xcframework"
rm -rf "$out/headers" "$out/sim"
echo "ok: $out/FreedomDeskCore.xcframework"
