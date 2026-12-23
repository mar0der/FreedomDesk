#!/usr/bin/env bash
# Render the app icon from its SVG sources and pack FreedomDesk.icns.
# Works on Linux and macOS; needs rsvg-convert (librsvg) and python3.
# Usage: packaging/macos/make-icon.sh   (commit the regenerated files)
set -euo pipefail
cd "$(dirname "$0")/icon"
mkdir -p png
for size in 16 32 64 128 256 512 1024; do
  # 16 and 32 px get a simplified drawing: fewer, bolder shapes.
  src=FreedomDesk.svg
  [ "$size" -le 32 ] && src=FreedomDesk-small.svg
  rsvg-convert -w "$size" -h "$size" "$src" -o "png/icon_$size.png"
done
python3 make_icns.py png FreedomDesk.icns
