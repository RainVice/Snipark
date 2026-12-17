#!/usr/bin/env python3
"""Generates Snipark app icons (Windows multi-size .ico and macOS .iconset) using pure Python stdlib."""
import argparse
import math
import os
import struct
import zlib

ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)

ICONSET_SPECS = (
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
)


def _clamp01(v: float) -> float:
    if v <= 0.0:
        return 0.0
    if v >= 1.0:
        return 1.0
    return v


def _lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def _sd_round_box(
    px: float, py: float, cx: float, cy: float, hx: float, hy: float, r: float
) -> float:
    dx = abs(px - cx) - (hx - r)
    dy = abs(py - cy) - (hy - r)
    ox = dx if dx > 0.0 else 0.0
    oy = dy if dy > 0.0 else 0.0
    return math.hypot(ox, oy) + min(max(dx, dy), 0.0) - r


def _over(
    bg_r: float,
    bg_g: float,
    bg_b: float,
    bg_a: float,
    sr: float,
    sg: float,
    sb: float,
    sa: float,
) -> tuple[float, float, float, float]:
    if sa <= 0.0:
        return bg_r, bg_g, bg_b, bg_a
    inv_sa = 1.0 - sa
    out_a = sa + bg_a * inv_sa
    if out_a <= 1e-6:
        return 0.0, 0.0, 0.0, 0.0
    k = bg_a * inv_sa
    inv_out = 1.0 / out_a
    return (
        (sr * sa + bg_r * k) * inv_out,
        (sg * sa + bg_g * k) * inv_out,
        (sb * sa + bg_b * k) * inv_out,
        out_a,
    )


def render_png_bytes(size: int) -> bytes:
    """Render an anti-aliased Snipark Cobalt clipboard emblem at `size x size` as RGBA PNG."""
    raw = bytearray()
    inv_size = 1.0 / size
    compact = size <= 24
    show_detent = size >= 32

    for y in range(size):
        raw.append(0)  # PNG filter type 0 (None)
        py = (y + 0.5) * inv_size
        for x in range(size):
            px = (x + 0.5) * inv_size

            # 1. Deep Cobalt rounded squircle backdrop (#2563EB -> #1854B4 -> #133E87)
            d_bg = _sd_round_box(px, py, 0.5, 0.5, 0.43, 0.43, 0.19)
            a_bg = _clamp01(0.5 - d_bg * size)
            if a_bg <= 0.0:
                raw.extend((0, 0, 0, 0))
                continue

            t_grad = _clamp01((px * 0.42 + py * 0.58 - 0.08) / 0.84)
            if t_grad < 0.5:
                u = t_grad * 2.0
                r = _lerp(37.0, 24.0, u)
                g = _lerp(99.0, 84.0, u)
                b = _lerp(235.0, 180.0, u)
            else:
                u = (t_grad - 0.5) * 2.0
                r = _lerp(24.0, 19.0, u)
                g = _lerp(84.0, 62.0, u)
                b = _lerp(180.0, 135.0, u)
            a = a_bg

            # Subtle inner top specular rim
            rim_dist = -d_bg
            if 0.0 < rim_dist < 0.026:
                rim_strength = (1.0 - rim_dist / 0.026) * _clamp01(1.15 - py * 1.4) * 0.22
                r, g, b, a = _over(r, g, b, a, 255.0, 255.0, 255.0, rim_strength * a_bg)

            # 2. Soft drop shadow beneath floating clipboard sheet
            d_sh = _sd_round_box(px, py, 0.5, 0.555, 0.242, 0.268, 0.068)
            if d_sh < 0.055:
                sh_a = _clamp01(1.0 - max(0.0, d_sh) / 0.055) * 0.26 * a_bg
                r, g, b, a = _over(r, g, b, a, 8.0, 22.0, 58.0, sh_a)

            # 3. Crisp white/vellum clipboard sheet (#FFFFFF -> #EEF3F9)
            d_sheet = _sd_round_box(px, py, 0.5, 0.535, 0.242, 0.268, 0.068)
            a_sheet = _clamp01(0.5 - d_sheet * size)
            if a_sheet > 0.0:
                st = _clamp01((py - 0.26) / 0.55)
                sr = _lerp(255.0, 238.0, st)
                sg = _lerp(255.0, 243.0, st)
                sb = _lerp(255.0, 249.0, st)
                r, g, b, a = _over(r, g, b, a, sr, sg, sb, a_sheet)

            # 4. Ledger lines (optical-size adapted for 16px/24px vs larger icons)
            if compact:
                d_l1 = _sd_round_box(px, py, 0.50, 0.49, 0.155, 0.038, 0.036)
                a_l1 = _clamp01(0.5 - d_l1 * size)
                if a_l1 > 0.0:
                    r, g, b, a = _over(r, g, b, a, 24.0, 84.0, 180.0, a_l1)

                d_l2 = _sd_round_box(px, py, 0.455, 0.64, 0.110, 0.036, 0.034)
                a_l2 = _clamp01(0.5 - d_l2 * size)
                if a_l2 > 0.0:
                    r, g, b, a = _over(r, g, b, a, 92.0, 110.0, 138.0, a_l2)
            else:
                d_l1 = _sd_round_box(px, py, 0.50, 0.455, 0.160, 0.028, 0.028)
                a_l1 = _clamp01(0.5 - d_l1 * size)
                if a_l1 > 0.0:
                    r, g, b, a = _over(r, g, b, a, 24.0, 84.0, 180.0, a_l1)

                d_l2 = _sd_round_box(px, py, 0.482, 0.570, 0.142, 0.025, 0.025)
                a_l2 = _clamp01(0.5 - d_l2 * size)
                if a_l2 > 0.0:
                    r, g, b, a = _over(r, g, b, a, 71.0, 85.0, 105.0, a_l2)

                d_l3 = _sd_round_box(px, py, 0.438, 0.682, 0.098, 0.025, 0.025)
                a_l3 = _clamp01(0.5 - d_l3 * size)
                if a_l3 > 0.0:
                    r, g, b, a = _over(r, g, b, a, 148.0, 163.0, 184.0, a_l3)

            # 5. Top clipboard clasp (cobalt collar + bright ice cap + precision detent)
            d_collar = _sd_round_box(px, py, 0.5, 0.262, 0.142, 0.062, 0.048)
            a_collar = _clamp01(0.5 - d_collar * size)
            if a_collar > 0.0:
                r, g, b, a = _over(r, g, b, a, 22.0, 72.0, 158.0, a_collar)

            d_clasp = _sd_round_box(px, py, 0.5, 0.258, 0.114, 0.042, 0.034)
            a_clasp = _clamp01(0.5 - d_clasp * size)
            if a_clasp > 0.0:
                ct = _clamp01((py - 0.215) / 0.085)
                cr = _lerp(255.0, 226.0, ct)
                cg = _lerp(255.0, 234.0, ct)
                cb = _lerp(255.0, 246.0, ct)
                r, g, b, a = _over(r, g, b, a, cr, cg, cb, a_clasp)

            if show_detent:
                d_det = _sd_round_box(px, py, 0.5, 0.258, 0.042, 0.013, 0.013)
                a_det = _clamp01(0.5 - d_det * size)
                if a_det > 0.0:
                    r, g, b, a = _over(r, g, b, a, 24.0, 84.0, 180.0, a_det)

            raw.extend(
                (
                    int(round(_clamp01(r / 255.0) * 255.0)),
                    int(round(_clamp01(g / 255.0) * 255.0)),
                    int(round(_clamp01(b / 255.0) * 255.0)),
                    int(round(_clamp01(a) * 255.0)),
                )
            )

    def _chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + _chunk(b"IEND", b"")
    )


def write_ico(path: str, cache: dict[int, bytes]) -> None:
    """Write a multi-resolution Windows .ico file (PNG-in-ICO, 32-bit RGBA)."""
    parent = os.path.dirname(path)
    if parent:
        os.makedirs(parent, exist_ok=True)

    frames = []
    for sz in ICO_SIZES:
        if sz not in cache:
            cache[sz] = render_png_bytes(sz)
        frames.append((sz, cache[sz]))

    header = struct.pack("<HHH", 0, 1, len(frames))
    directory = bytearray()
    offset = 6 + 16 * len(frames)
    for sz, png in frames:
        dim = 0 if sz >= 256 else sz
        directory.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), offset))
        offset += len(png)

    with open(path, "wb") as f:
        f.write(header)
        f.write(directory)
        for _, png in frames:
            f.write(png)


def write_iconset(out_dir: str, cache: dict[int, bytes]) -> None:
    """Write a macOS .iconset directory suitable for `iconutil -c icns`."""
    os.makedirs(out_dir, exist_ok=True)
    for filename, sz in ICONSET_SPECS:
        if sz not in cache:
            cache[sz] = render_png_bytes(sz)
        with open(os.path.join(out_dir, filename), "wb") as f:
            f.write(cache[sz])


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate Snipark Windows .ico and/or macOS .iconset icons."
    )
    parser.add_argument("--ico", help="Output path for multi-size Windows .ico file")
    parser.add_argument("--iconset", help="Output directory for macOS .iconset PNGs")
    args = parser.parse_args()

    if not args.ico and not args.iconset:
        parser.error("specify at least one of --ico or --iconset")

    cache: dict[int, bytes] = {}
    if args.ico:
        write_ico(args.ico, cache)
    if args.iconset:
        write_iconset(args.iconset, cache)


if __name__ == "__main__":
    main()
