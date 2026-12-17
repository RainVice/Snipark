#!/usr/bin/env python3
"""Generates a crisp Snipark macOS .iconset directory using pure Python stdlib."""
import os
import struct
import sys
import zlib


def write_png(path: str, size: int) -> None:
    raw = bytearray()
    for y in range(size):
        raw.append(0)  # filter type 0
        ny = y / size
        for x in range(size):
            nx = x / size
            # Rounded cobalt workbench badge with crisp white clip bar & ledger lines
            in_card = 0.12 <= nx <= 0.88 and 0.16 <= ny <= 0.90
            dx = max(0.0, 0.24 - nx, nx - 0.76)
            dy = max(0.0, 0.28 - ny, ny - 0.78)
            in_rounded = in_card and (dx * dx + dy * dy <= 0.12 * 0.12)
            in_clip = 0.34 <= nx <= 0.66 and 0.08 <= ny <= 0.24
            in_line1 = 0.26 <= nx <= 0.74 and 0.40 <= ny <= 0.48
            in_line2 = 0.26 <= nx <= 0.62 and 0.58 <= ny <= 0.66

            if in_clip:
                raw.extend((241, 244, 248, 255))
            elif in_rounded:
                if in_line1 or in_line2:
                    raw.extend((255, 255, 255, 245))
                else:
                    raw.extend((24, 84, 180, 255))
            else:
                raw.extend((0, 0, 0, 0))

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)


def main() -> None:
    out_dir = sys.argv[1]
    os.makedirs(out_dir, exist_ok=True)
    specs = [
        ("icon_16x16.png", 16),
        ("icon_16x16@2x.png", 32),
        ("icon_32x32.png", 32),
        ("icon_32x32@2x.png", 64),
        ("icon_128x128.png", 128),
        ("icon_128x128@2x.png", 256),
        ("icon_256x256.png", 256),
        ("icon_256x256@2x.png", 512),
        ("icon_512x512.png", 512),
    ]
    for name, sz in specs:
        write_png(os.path.join(out_dir, name), sz)


if __name__ == "__main__":
    main()
