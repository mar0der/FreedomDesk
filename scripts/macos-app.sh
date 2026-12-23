#!/usr/bin/env bash
# Build FreedomDesk.app around a release binary (macOS). Unsigned apart from an
# ad-hoc signature, which Apple Silicon requires to launch.
# CODESIGN_IDENTITY="name" signs with that certificate instead. For a Mac host
# this matters: macOS ties Screen Recording / Accessibility grants to the
# signature, and an ad-hoc one changes with every build (see docs/macos-host.md).
# Usage: scripts/macos-app.sh target/release/freedomdesk dist/
set -euo pipefail
bin=$1 out=$2
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
build=${GITHUB_RUN_NUMBER:-0}
app="$out/FreedomDesk.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/freedomdesk"
cp packaging/macos/icon/FreedomDesk.icns "$app/Contents/Resources/FreedomDesk.icns"
# Background host: "FreedomDesk.app/Contents/Resources/macos-host-agent.sh install"
cp scripts/macos-host-agent.sh packaging/macos/org.freedomdesk.host.plist "$app/Contents/Resources/"
sed -e "s/@VERSION@/$version/" -e "s/@BUILD@/$build/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign "${CODESIGN_IDENTITY:--}" "$app"
codesign --verify --verbose "$app"
(cd "$out" && ditto -c -k --keepParent FreedomDesk.app FreedomDesk-macos-aarch64.app.zip && rm -rf FreedomDesk.app)
