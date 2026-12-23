#!/usr/bin/env python3
"""Pack icon_<size>.png files into an .icns (iconutil exists only on macOS).

An .icns is `icns` + u32 total length, then chunks of 4-byte type + u32 length
(header included) + data. All types used here take PNG data (macOS 10.7+).
Usage: make_icns.py PNG_DIR OUT.icns
"""
import struct
import sys
from pathlib import Path

CHUNKS = [
    ("icp4", 16),
    ("icp5", 32),
    ("ic07", 128),
    ("ic08", 256),
    ("ic09", 512),
    ("ic10", 1024),  # 512@2x
    ("ic11", 32),  # 16@2x
    ("ic12", 64),  # 32@2x
    ("ic13", 256),  # 128@2x
    ("ic14", 512),  # 256@2x
]


def main(png_dir, out):
    body = b""
    for kind, size in CHUNKS:
        png = (Path(png_dir) / f"icon_{size}.png").read_bytes()
        if png[:8] != b"\x89PNG\r\n\x1a\n" or struct.unpack(">II", png[16:24]) != (size, size):
            sys.exit(f"icon_{size}.png is not a {size}x{size} PNG")
        body += kind.encode() + struct.pack(">I", len(png) + 8) + png
    Path(out).write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)
    print(f"{out}: {len(CHUNKS)} images, {len(body) + 8} bytes")


if __name__ == "__main__":
    main(*sys.argv[1:3])
