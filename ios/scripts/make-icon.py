#!/usr/bin/env python3
"""Render the iOS app icon from packaging/macos/icon/FreedomDesk.svg.

iOS masks the icon itself and rejects transparency, so the macOS squircle, its margin and its
shadow are replaced by a full-bleed background. Needs rsvg-convert and Pillow.
"""
import pathlib
import re
import subprocess
import tempfile

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[2]
ICON = ROOT / "packaging/macos/icon"
ASSETS = ROOT / "ios/FreedomDesk/Assets.xcassets"

svg = (ICON / "FreedomDesk.svg").read_text()
svg = svg.replace('viewBox="0 0 1024 1024"', 'viewBox="100 100 824 824"', 1)
head, body = svg.split("</defs>", 1)
squircle = r'<path d="M383\.41 100L[^"]*"([^>]*)/>'


def full_bleed(m: re.Match) -> str:
    fill = re.search(r'fill="url\(#(bg|glow)\)"', m.group(1))
    return f'<rect x="100" y="100" width="824" height="824" {fill.group(0)}/>' if fill else ""


body, n = re.subn(squircle, full_bleed, body)
assert n == 4, f"the SVG changed: {n} squircle paths, expected 4"

with tempfile.TemporaryDirectory() as d:
    src, png = pathlib.Path(d, "i.svg"), pathlib.Path(d, "i.png")
    src.write_text(head + "</defs>" + body)
    subprocess.run(["rsvg-convert", "-w", "1024", "-h", "1024", "-o", png, src], check=True)
    Image.open(png).convert("RGB").save(ASSETS / "AppIcon.appiconset/icon_1024.png", optimize=True)

# The in-app logo keeps the rounded, transparent original.
(ASSETS / "Logo.imageset/logo.png").write_bytes((ICON / "png/icon_256.png").read_bytes())
