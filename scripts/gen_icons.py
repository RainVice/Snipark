#!/usr/bin/env python3
"""Generates Snipark app icons (Windows multi-size .ico and macOS .iconset) from assets/Snipark.png using pure Python stdlib."""
import argparse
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

DEFAULT_SOURCE = os.path.normpath(
    os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "Snipark.png")
)


def _paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_rgba_png(path: str) -> tuple[int, int, bytearray]:
    """Decode an 8-bit non-interlaced RGBA PNG into `(width, height, rgba_bytes)` via stdlib only."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"not a PNG file: {path}")

    pos = 8
    width = height = 0
    bit_depth = color_type = interlace = 0
    idat = bytearray()
    while pos + 8 <= len(data):
        length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
        chunk = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, _, _, interlace = struct.unpack(
                ">IIBBBBB", chunk
            )
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break

    if bit_depth != 8 or color_type != 6 or interlace != 0:
        raise ValueError(
            f"unsupported PNG format in {path}: bit_depth={bit_depth}, color_type={color_type}, interlace={interlace}"
        )

    raw = zlib.decompress(bytes(idat))
    bpp = 4
    stride = width * bpp
    out = bytearray(width * height * bpp)

    src_pos = 0
    for y in range(height):
        flt = raw[src_pos]
        src_pos += 1
        row_start = y * stride
        prev_start = (y - 1) * stride
        for x in range(stride):
            v = raw[src_pos + x]
            a = out[row_start + x - bpp] if x >= bpp else 0
            b = out[prev_start + x] if y > 0 else 0
            c = out[prev_start + x - bpp] if (y > 0 and x >= bpp) else 0
            if flt == 0:
                recon = v
            elif flt == 1:
                recon = (v + a) & 0xFF
            elif flt == 2:
                recon = (v + b) & 0xFF
            elif flt == 3:
                recon = (v + ((a + b) >> 1)) & 0xFF
            elif flt == 4:
                recon = (v + _paeth(a, b, c)) & 0xFF
            else:
                raise ValueError(f"unsupported PNG filter {flt}")
            out[row_start + x] = recon
        src_pos += stride

    return width, height, out


def encode_rgba_png(width: int, height: int, rgba: bytes | bytearray) -> bytes:
    """Encode an 8-bit RGBA buffer into a standard PNG byte string."""
    stride = width * 4
    raw = bytearray((stride + 1) * height)
    dst = 0
    for y in range(height):
        raw[dst] = 0
        dst += 1
        src = y * stride
        raw[dst : dst + stride] = rgba[src : src + stride]
        dst += stride

    def _chunk(tag: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + _chunk(b"IEND", b"")
    )


def crop_rgba(
    rgba: bytearray, w: int, h: int, inset: int
) -> tuple[int, int, bytearray]:
    """Symmetrically trims `inset` pixels from all 4 sides of an RGBA image."""
    if inset <= 0 or inset * 2 >= min(w, h):
        return w, h, rgba
    nw = w - inset * 2
    nh = h - inset * 2
    out = bytearray(nw * nh * 4)
    for y in range(nh):
        s_off = ((y + inset) * w + inset) * 4
        d_off = y * nw * 4
        out[d_off : d_off + nw * 4] = rgba[s_off : s_off + nw * 4]
    return nw, nh, out


def resize_area_rgba(
    src: bytearray, sw: int, sh: int, dw: int, dh: int
) -> bytearray:
    """Premultiplied-alpha area-box downsampler for ultra-clean anti-aliased icons."""
    if sw == dw and sh == dh:
        return bytearray(src)

    out = bytearray(dw * dh * 4)
    scale_x = sw / dw
    scale_y = sh / dh

    for dy in range(dh):
        sy0 = dy * scale_y
        sy1 = (dy + 1) * scale_y
        iy0 = int(sy0)
        iy1 = min(sh - 1, int(sy1))
        for dx in range(dw):
            sx0 = dx * scale_x
            sx1 = (dx + 1) * scale_x
            ix0 = int(sx0)
            ix1 = min(sw - 1, int(sx1))

            acc_r = acc_g = acc_b = acc_a = acc_w = 0.0
            for sy in range(iy0, iy1 + 1):
                wy = min(sy + 1.0, sy1) - max(float(sy), sy0)
                if wy <= 0.0:
                    continue
                row_off = sy * sw * 4
                for sx in range(ix0, ix1 + 1):
                    wx = min(sx + 1.0, sx1) - max(float(sx), sx0)
                    if wx <= 0.0:
                        continue
                    w = wx * wy
                    idx = row_off + sx * 4
                    a = src[idx + 3] / 255.0
                    wa = w * a
                    acc_r += src[idx] * wa
                    acc_g += src[idx + 1] * wa
                    acc_b += src[idx + 2] * wa
                    acc_a += wa
                    acc_w += w

            d_idx = (dy * dw + dx) * 4
            if acc_w > 0.0 and acc_a > 1e-6:
                out_a = acc_a / acc_w
                inv_a = 1.0 / acc_a
                out[d_idx] = min(255, max(0, int(round(acc_r * inv_a))))
                out[d_idx + 1] = min(255, max(0, int(round(acc_g * inv_a))))
                out[d_idx + 2] = min(255, max(0, int(round(acc_b * inv_a))))
                out[d_idx + 3] = min(255, max(0, int(round(out_a * 255.0))))

    return out


def render_size_png(
    src_rgba: bytearray, sw: int, sh: int, target_size: int, tight_margin: bool = False
) -> bytes:
    """Resizes master RGBA icon to `target_size x target_size` PNG bytes."""
    if tight_margin and target_size <= 48:
        # Trim ~4.5% outer margin on tiny Windows ICO frames so 16-48px taskbar/Explorer icons fill boldly.
        inset = int(round(min(sw, sh) * 0.045))
        cw, ch, cropped = crop_rgba(src_rgba, sw, sh, inset)
        resized = resize_area_rgba(cropped, cw, ch, target_size, target_size)
    else:
        resized = resize_area_rgba(src_rgba, sw, sh, target_size, target_size)
    return encode_rgba_png(target_size, target_size, resized)


def write_ico(path: str, src_rgba: bytearray, sw: int, sh: int) -> None:
    """Write a multi-resolution Windows .ico file (PNG-in-ICO, 32-bit RGBA)."""
    parent = os.path.dirname(path)
    if parent:
        os.makedirs(parent, exist_ok=True)

    frames = []
    for sz in ICO_SIZES:
        png = render_size_png(src_rgba, sw, sh, sz, tight_margin=True)
        frames.append((sz, png))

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


def write_iconset(out_dir: str, src_rgba: bytearray, sw: int, sh: int) -> None:
    """Write a macOS .iconset directory suitable for `iconutil -c icns`."""
    os.makedirs(out_dir, exist_ok=True)
    cache: dict[int, bytes] = {}
    for filename, sz in ICONSET_SPECS:
        if sz not in cache:
            cache[sz] = render_size_png(src_rgba, sw, sh, sz, tight_margin=False)
        with open(os.path.join(out_dir, filename), "wb") as f:
            f.write(cache[sz])


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate Snipark Windows .ico and/or macOS .iconset icons from assets/Snipark.png."
    )
    parser.add_argument("--source", default=DEFAULT_SOURCE, help="Path to 1024x1024 master RGBA PNG")
    parser.add_argument("--ico", help="Output path for multi-size Windows .ico file")
    parser.add_argument("--iconset", help="Output directory for macOS .iconset PNGs")
    args = parser.parse_args()

    if not args.ico and not args.iconset:
        parser.error("specify at least one of --ico or --iconset")

    sw, sh, src_rgba = decode_rgba_png(args.source)
    if args.ico:
        write_ico(args.ico, src_rgba, sw, sh)
    if args.iconset:
        write_iconset(args.iconset, src_rgba, sw, sh)


if __name__ == "__main__":
    main()
