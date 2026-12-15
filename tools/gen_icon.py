"""Generate the multi-resolution Windows app icon (`assets/canopy.ico`) for Canopy.

Uses only the Python standard library (`argparse`, `math`, `pathlib`, `struct`,
`zlib`) to render the brand icon matching `assets/canopy-logo.svg` in 128x128
design coordinates across 16, 24, 32, 48, 64, 128, and 256 px frames.
"""

from __future__ import annotations

import argparse
import math
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "assets" / "canopy.ico"
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)


def _clamp01(v: float) -> float:
    if v <= 0.0:
        return 0.0
    if v >= 1.0:
        return 1.0
    return v


def _lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def _lerp_color(
    c0: tuple[float, float, float, float],
    c1: tuple[float, float, float, float],
    t: float,
) -> tuple[float, float, float, float]:
    t = _clamp01(t)
    return (
        _lerp(c0[0], c1[0], t),
        _lerp(c0[1], c1[1], t),
        _lerp(c0[2], c1[2], t),
        _lerp(c0[3], c1[3], t),
    )


def _grad_3(
    c0: tuple[float, float, float, float],
    c1: tuple[float, float, float, float],
    c2: tuple[float, float, float, float],
    t: float,
) -> tuple[float, float, float, float]:
    t = _clamp01(t)
    if t <= 0.5:
        return _lerp_color(c0, c1, t * 2.0)
    return _lerp_color(c1, c2, (t - 0.5) * 2.0)


def _linear_grad_t(x: float, y: float, x0: float, y0: float, x1: float, y1: float) -> float:
    dx = x1 - x0
    dy = y1 - y0
    denom = dx * dx + dy * dy
    if denom <= 1e-9:
        return 0.0
    return _clamp01(((x - x0) * dx + (y - y0) * dy) / denom)


def _sd_rounded_rect(px: float, py: float, x0: float, y0: float, x1: float, y1: float, r: float) -> float:
    cx = (x0 + x1) * 0.5
    cy = (y0 + y1) * 0.5
    hx = (x1 - x0) * 0.5
    hy = (y1 - y0) * 0.5
    r = min(r, hx, hy)
    qx = abs(px - cx) - (hx - r)
    qy = abs(py - cy) - (hy - r)
    ax = max(qx, 0.0)
    ay = max(qy, 0.0)
    return math.hypot(ax, ay) + min(max(qx, qy), 0.0) - r


def _smoothstep_cov(sd: float, aa: float) -> float:
    if sd <= -aa:
        return 1.0
    if sd >= aa:
        return 0.0
    t = 0.5 - sd / (2.0 * aa)
    return t * t * (3.0 - 2.0 * t)


def _stroke_cov(sd: float, half_width: float, aa: float) -> float:
    return _smoothstep_cov(abs(sd) - half_width, aa)


def _over_premul(
    dst_r: float,
    dst_g: float,
    dst_b: float,
    dst_a: float,
    src_rgba: tuple[float, float, float, float],
    cov: float,
) -> tuple[float, float, float, float]:
    if cov <= 0.0 or src_rgba[3] <= 0.0:
        return dst_r, dst_g, dst_b, dst_a
    sa = src_rgba[3] * cov
    sr = src_rgba[0] * sa
    sg = src_rgba[1] * sa
    sb = src_rgba[2] * sa
    inv = 1.0 - sa
    return (
        sr + dst_r * inv,
        sg + dst_g * inv,
        sb + dst_b * inv,
        sa + dst_a * inv,
    )


def _sample_canopy(x: float, y: float, px_in_design: float) -> tuple[float, float, float, float]:
    """Sample premultiplied linear RGBA in 128x128 design space."""
    aa = max(0.35, px_in_design * 0.55)

    r_acc = 0.0
    g_acc = 0.0
    b_acc = 0.0
    a_acc = 0.0

    # 1. Outer dark-glass squircle: x=8..120, y=8..120, rx=28
    sd_outer = _sd_rounded_rect(x, y, 8.0, 8.0, 120.0, 120.0, 28.0)
    cov_outer = _smoothstep_cov(sd_outer, aa)
    if cov_outer <= 0.0:
        return 0.0, 0.0, 0.0, 0.0

    t_bg = _linear_grad_t(x, y, 16.0, 8.0, 112.0, 120.0)
    bg_col = _lerp_color(
        (30.0 / 255.0, 36.0 / 255.0, 48.0 / 255.0, 1.0),
        (13.0 / 255.0, 17.0 / 255.0, 23.0 / 255.0, 1.0),
        t_bg,
    )
    r_acc, g_acc, b_acc, a_acc = _over_premul(r_acc, g_acc, b_acc, a_acc, bg_col, cov_outer)

    # 2. Subtle top glass sheen inside top portion of squircle
    # Curved highlight fading around y=30..44 inside x=10..118, y=10..118
    sheen_cutoff = 30.0 + 14.0 * _clamp01(abs(x - 64.0) / 54.0) ** 1.4
    if y < sheen_cutoff + aa:
        sd_inner = _sd_rounded_rect(x, y, 10.0, 10.0, 118.0, 118.0, 26.0)
        cov_inner = _smoothstep_cov(sd_inner, aa)
        cov_cut = _smoothstep_cov(y - sheen_cutoff, aa)
        cov_sheen = cov_inner * cov_cut
        if cov_sheen > 0.0:
            r_acc, g_acc, b_acc, a_acc = _over_premul(
                r_acc, g_acc, b_acc, a_acc, (1.0, 1.0, 1.0, 0.05), cov_sheen
            )

    # 3. Crisp outer rim stroke (~1.5px in 128-space, slightly thicker at small sizes)
    rim_half = max(0.75, min(2.2, px_in_design * 0.45))
    sd_rim = _sd_rounded_rect(x, y, 8.75, 8.75, 119.25, 119.25, 27.25)
    cov_rim = _stroke_cov(sd_rim, rim_half, aa) * cov_outer
    if cov_rim > 0.0:
        t_rim = _linear_grad_t(x, y, 16.0, 8.0, 112.0, 120.0)
        rim_col = _grad_3(
            (1.0, 1.0, 1.0, 0.34),
            (100.0 / 255.0, 210.0 / 255.0, 1.0, 0.18),
            (1.0, 1.0, 1.0, 0.08),
            t_rim,
        )
        r_acc, g_acc, b_acc, a_acc = _over_premul(r_acc, g_acc, b_acc, a_acc, rim_col, cov_rim)

    # 4. Top Canopy arch bar: x=26..102, y=28..42, rx=7
    sd_arch = _sd_rounded_rect(x, y, 26.0, 28.0, 102.0, 42.0, 7.0)
    cov_arch = _smoothstep_cov(sd_arch, aa)
    if cov_arch > 0.0:
        t_arch = _linear_grad_t(x, y, 26.0, 30.0, 102.0, 62.0)
        arch_col = _grad_3(
            (100.0 / 255.0, 210.0 / 255.0, 1.0, 1.0),
            (10.0 / 255.0, 132.0 / 255.0, 1.0, 1.0),
            (94.0 / 255.0, 92.0 / 255.0, 230.0 / 255.0, 1.0),
            t_arch,
        )
        r_acc, g_acc, b_acc, a_acc = _over_premul(r_acc, g_acc, b_acc, a_acc, arch_col, cov_arch)

        sd_arch_rim = _sd_rounded_rect(x, y, 26.5, 28.5, 101.5, 41.5, 6.5)
        cov_arch_rim = _stroke_cov(sd_arch_rim, max(0.5, px_in_design * 0.25), aa) * cov_arch
        if cov_arch_rim > 0.0:
            r_acc, g_acc, b_acc, a_acc = _over_premul(
                r_acc, g_acc, b_acc, a_acc, (1.0, 1.0, 1.0, 0.28), cov_arch_rim
            )

    # 5. 2x2 translucent glass tiles beneath the bar
    # Top-left: x=34..60, y=50..72, rx=6.5, gradient #64D2FF (0.95) -> #0A84FF (0.85)
    # Top-right: x=68..94, y=50..72, rx=6.5, gradient #0A84FF (0.90) -> #5E5CE6 (0.90)
    # Bottom-left: x=34..60, y=78..100, rx=6.5, #5E5CE6 (0.88)
    # Bottom-right: x=68..94, y=78..100, rx=6.5, #64D2FF (0.88)
    tiles = (
        (
            34.0,
            50.0,
            60.0,
            72.0,
            (100.0 / 255.0, 210.0 / 255.0, 1.0, 0.95),
            (10.0 / 255.0, 132.0 / 255.0, 1.0, 0.85),
            (34.0, 54.0, 60.0, 80.0),
        ),
        (
            68.0,
            50.0,
            94.0,
            72.0,
            (10.0 / 255.0, 132.0 / 255.0, 1.0, 0.90),
            (94.0 / 255.0, 92.0 / 255.0, 230.0 / 255.0, 0.90),
            (68.0, 54.0, 94.0, 80.0),
        ),
        (
            34.0,
            78.0,
            60.0,
            100.0,
            (94.0 / 255.0, 92.0 / 255.0, 230.0 / 255.0, 0.88),
            (94.0 / 255.0, 92.0 / 255.0, 230.0 / 255.0, 0.88),
            (34.0, 78.0, 60.0, 100.0),
        ),
        (
            68.0,
            78.0,
            94.0,
            100.0,
            (100.0 / 255.0, 210.0 / 255.0, 1.0, 0.88),
            (100.0 / 255.0, 210.0 / 255.0, 1.0, 0.88),
            (68.0, 78.0, 94.0, 100.0),
        ),
    )

    tile_rim_half = max(0.5, px_in_design * 0.25)
    for x0, y0, x1, y1, c0, c1, (gx0, gy0, gx1, gy1) in tiles:
        sd_tile = _sd_rounded_rect(x, y, x0, y0, x1, y1, 6.5)
        cov_tile = _smoothstep_cov(sd_tile, aa)
        if cov_tile > 0.0:
            t_tile = _linear_grad_t(x, y, gx0, gy0, gx1, gy1)
            tile_col = _lerp_color(c0, c1, t_tile)
            r_acc, g_acc, b_acc, a_acc = _over_premul(
                r_acc, g_acc, b_acc, a_acc, tile_col, cov_tile
            )

            sd_tile_rim = _sd_rounded_rect(x, y, x0 + 0.5, y0 + 0.5, x1 - 0.5, y1 - 0.5, 6.0)
            cov_tile_rim = _stroke_cov(sd_tile_rim, tile_rim_half, aa) * cov_tile
            if cov_tile_rim > 0.0:
                r_acc, g_acc, b_acc, a_acc = _over_premul(
                    r_acc, g_acc, b_acc, a_acc, (1.0, 1.0, 1.0, 0.22), cov_tile_rim
                )

    return r_acc, g_acc, b_acc, a_acc


def render_rgba(size: int) -> bytes:
    """Render straight RGBA8 bytes (top-down) for the given square pixel size."""
    ss = 4 if size <= 64 else 2
    px_in_design = 128.0 / float(size)
    inv_samples = 1.0 / float(ss * ss)
    step = 1.0 / float(ss)

    out = bytearray(size * size * 4)
    idx = 0
    for py in range(size):
        for px in range(size):
            pr = 0.0
            pg = 0.0
            pb = 0.0
            pa = 0.0
            for sy in range(ss):
                dy = (py + (sy + 0.5) * step) * px_in_design
                for sx in range(ss):
                    dx = (px + (sx + 0.5) * step) * px_in_design
                    sr, sg, sb, sa = _sample_canopy(dx, dy, px_in_design)
                    pr += sr
                    pg += sg
                    pb += sb
                    pa += sa

            pr *= inv_samples
            pg *= inv_samples
            pb *= inv_samples
            pa *= inv_samples

            if pa > 1e-6:
                r = int(round(_clamp01(pr / pa) * 255.0))
                g = int(round(_clamp01(pg / pa) * 255.0))
                b = int(round(_clamp01(pb / pa) * 255.0))
                a = int(round(_clamp01(pa) * 255.0))
            else:
                r = g = b = a = 0

            out[idx] = r
            out[idx + 1] = g
            out[idx + 2] = b
            out[idx + 3] = a
            idx += 4
    return bytes(out)


def encode_png(size: int, rgba: bytes) -> bytes:
    """Encode top-down RGBA8 bytes into a lossless PNG."""
    stride = size * 4
    raw = bytearray()
    for y in range(size):
        raw.append(0)  # Filter type 0 (None)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    def chunk(tag: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def encode_ico_dib(size: int, rgba: bytes) -> bytes:
    """Encode top-down RGBA8 bytes as a 32-bit BGRA DIB + 1-bpp AND mask for ICO."""
    xor_bytes = size * size * 4
    and_row_stride = ((size + 31) // 32) * 4
    and_bytes = and_row_stride * size

    header = struct.pack(
        "<IIIHHIIIIII",
        40,  # biSize
        size,  # biWidth
        size * 2,  # biHeight (XOR + AND)
        1,  # biPlanes
        32,  # biBitCount
        0,  # biCompression (BI_RGB)
        xor_bytes + and_bytes,  # biSizeImage
        0,
        0,
        0,
        0,
    )

    pixels = bytearray(xor_bytes)
    p_idx = 0
    for y in range(size - 1, -1, -1):  # bottom-up DIB
        row_off = y * size * 4
        for x in range(size):
            o = row_off + x * 4
            pixels[p_idx] = rgba[o + 2]  # B
            pixels[p_idx + 1] = rgba[o + 1]  # G
            pixels[p_idx + 2] = rgba[o]  # R
            pixels[p_idx + 3] = rgba[o + 3]  # A
            p_idx += 4

    and_mask = b"\x00" * and_bytes
    return header + bytes(pixels) + and_mask


def build_ico(preview_path: Path | None = None) -> bytes:
    frames: list[tuple[int, bytes]] = []
    for sz in ICO_SIZES:
        rgba = render_rgba(sz)
        if sz <= 48:
            payload = encode_ico_dib(sz, rgba)
        else:
            payload = encode_png(sz, rgba)
            if sz == 256 and preview_path is not None:
                preview_path.parent.mkdir(parents=True, exist_ok=True)
                preview_path.write_bytes(payload)
        frames.append((sz, payload))

    header = struct.pack("<HHH", 0, 1, len(frames))
    dir_entries = bytearray()
    offset = 6 + 16 * len(frames)
    for sz, payload in frames:
        b_w = 0 if sz >= 256 else sz
        b_h = 0 if sz >= 256 else sz
        dir_entries.extend(
            struct.pack(
                "<BBBBHHII",
                b_w,
                b_h,
                0,
                0,
                1,
                32,
                len(payload),
                offset,
            )
        )
        offset += len(payload)

    return header + bytes(dir_entries) + b"".join(p for _, p in frames)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate Canopy Windows app icon.")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output .ico path")
    parser.add_argument("--preview", type=Path, default=None, help="Optional 256px PNG preview path")
    args = parser.parse_args()

    ico_bytes = build_ico(preview_path=args.preview)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(ico_bytes)
    print(f"Wrote {args.out} ({len(ico_bytes)} bytes, {len(ICO_SIZES)} frames)")


if __name__ == "__main__":
    main()
