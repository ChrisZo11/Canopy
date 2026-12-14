"""Generate the animated SVGs used by README.md.

    python tools/readme_art.py

Writes:
    assets/hero-banner.svg    animated banner with a live dock-magnification demo
    assets/launcher-demo.svg  Canopy Launcher start/stop walkthrough (embeds the
                              launcher-stopped.jpg / launcher-running.jpg screenshots)

Both files use only CSS keyframes and SMIL, so they animate when GitHub renders
them through <img>. Motion is disabled under prefers-reduced-motion.
"""

from __future__ import annotations

import base64
import math
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"

FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI Variable Display', 'Segoe UI', Inter, Roboto, sans-serif"
EASE_OUT = "cubic-bezier(.22,1,.36,1)"


def pct(f: float) -> str:
    return f"{f * 100:.2f}".rstrip("0").rstrip(".") + "%"


def keyframes(name: str, frames: list[tuple[float, str]]) -> str:
    """Emit @keyframes, dropping frames that equal both neighbours (lossless for linear timing)."""
    kept = []
    for i, (t, v) in enumerate(frames):
        if 0 < i < len(frames) - 1 and frames[i - 1][1] == v == frames[i + 1][1]:
            continue
        kept.append((t, v))
    body = "".join(f"{pct(t)}{{{v}}}" for t, v in kept)
    return f"@keyframes {name}{{{body}}}"


# --------------------------------------------------------------------------- hero

W, H = 1200, 460
CX = W / 2

# Dock geometry (mirrors the real cosine magnification in src/dock.rs, simplified)
N, BASE, GAP, PAD, MAG, RADIUS = 9, 46, 12, 12, 1.62, 150
TILE_BOTTOM = 424
DOCK_PERIOD = 10.0
SAMPLES = 120

base_span = N * BASE + (N - 1) * GAP
base_centers = [CX - base_span / 2 + BASE / 2 + i * (BASE + GAP) for i in range(N)]


def dock_layout(cursor: float | None):
    sizes = []
    for c in base_centers:
        if cursor is None or abs(cursor - c) >= RADIUS:
            sizes.append(BASE)
        else:
            w = (math.cos(math.pi * (cursor - c) / RADIUS) + 1) / 2
            sizes.append(BASE * (1 + (MAG - 1) * w))
    total = sum(sizes) + GAP * (N - 1)
    x = CX - total / 2
    centers = []
    for s in sizes:
        centers.append(x + s / 2)
        x += s + GAP
    return sizes, centers, CX - total / 2 - PAD, total + 2 * PAD


def ease(u: float) -> float:
    return 0.5 - 0.5 * math.cos(math.pi * max(0.0, min(1.0, u)))


def cursor_at(f: float) -> float | None:
    left, right = base_centers[0] - RADIUS - 10, base_centers[-1] + RADIUS + 10
    if 0.06 <= f <= 0.46:
        return left + (right - left) * ease((f - 0.06) / 0.40)
    if 0.52 <= f <= 0.92:
        return right - (right - left) * ease((f - 0.52) / 0.40)
    return None


def dock_icon(i: int) -> str:
    """Abstract app glyphs inside a 46x46 squircle."""
    sq = f'<rect width="46" height="46" rx="12" fill="url(#ic{i})"/>'
    rim = '<rect x=".5" y=".5" width="45" height="45" rx="11.5" stroke="#fff" stroke-opacity=".22"/>'
    glyph = [
        # files
        '<path d="M11 15a3 3 0 0 1 3-3h6l3 3h9a3 3 0 0 1 3 3v12a3 3 0 0 1-3 3H14a3 3 0 0 1-3-3z" fill="#fff" fill-opacity=".92"/>',
        # browser
        '<circle cx="23" cy="23" r="12" stroke="#fff" stroke-width="2.4"/><path d="M28 18l-3.2 7.8L17 28l3.2-7.8z" fill="#fff"/>',
        # terminal
        f'<text x="10" y="29" font-family="Consolas, Menlo, monospace" font-size="15" font-weight="700" fill="#30D158">&gt;_</text>',
        # mail
        '<rect x="10" y="14" width="26" height="18" rx="3" fill="#fff"/><path d="M11 15.5l12 9 12-9" stroke="#0A84FF" stroke-width="2" fill="none"/>',
        # music
        '<path d="M19 30V15l12-3v15" stroke="#fff" stroke-width="2.6" fill="none" stroke-linejoin="round"/><circle cx="16.5" cy="30" r="3.6" fill="#fff"/><circle cx="28.5" cy="27" r="3.6" fill="#fff"/>',
        # photos
        '<circle cx="23" cy="23" r="7" fill="#FFD60A"/><g stroke="#fff" stroke-width="2.4" stroke-linecap="round"><path d="M23 9v3M23 34v3M9 23h3M34 23h3M13 13l2 2M31 31l2 2M13 33l2-2M31 15l2-2"/></g>',
        # notes
        '<rect x="0" y="0" width="46" height="12" rx="0" fill="#fff" fill-opacity=".35"/><g stroke="#8a6d00" stroke-opacity=".55" stroke-width="2" stroke-linecap="round"><path d="M11 21h24M11 27h24M11 33h15"/></g>',
        # code
        f'<text x="23" y="29" text-anchor="middle" font-family="Consolas, Menlo, monospace" font-size="15" font-weight="700" fill="#fff">&lt;/&gt;</text>',
        # settings
        '<circle cx="23" cy="23" r="10" stroke="#fff" stroke-width="5" stroke-dasharray="3.6 3.25" fill="none"/><circle cx="23" cy="23" r="6.5" stroke="#fff" stroke-width="2.4" fill="none"/>',
    ][i]
    clip = f'<g clip-path="url(#sq)">{glyph}</g>' if i == 6 else glyph
    return sq + clip + rim


ICON_GRADS = [
    ("#64D2FF", "#0A84FF"), ("#5AC8FA", "#0060DF"), ("#3A3F4B", "#11141A"),
    ("#4FB3FF", "#0A6CFF"), ("#FF6482", "#E5174A"), ("#FF9F0A", "#FF375F"),
    ("#FFE066", "#FFC300"), ("#7D7AFF", "#4B3FD6"), ("#A1A7B3", "#5F6673"),
]
RUNNING = {0, 1, 2, 7}


def build_hero() -> str:
    frames = [i / SAMPLES for i in range(SAMPLES + 1)]
    layouts = [(f, cursor_at(f), dock_layout(cursor_at(f))) for f in frames]

    css = []
    tiles, dots = [], []
    for i in range(N):
        bx = base_centers[i]
        tf, df = [], []
        for f, _, (sizes, centers, _, _) in layouts:
            dx = centers[i] - bx
            k = sizes[i] / BASE
            tf.append((f, f"transform:translate({dx:.2f}px,0) scale({k:.3f})"))
            df.append((f, f"transform:translate({dx:.2f}px,0)"))
        css.append(keyframes(f"t{i}", tf))
        css.append(f".t{i}{{transform-origin:{bx:.1f}px {TILE_BOTTOM}px;animation:t{i} {DOCK_PERIOD}s linear 1.8s infinite}}")
        tiles.append(
            f'<g class="t{i}"><g transform="translate({bx - BASE / 2:.1f} {TILE_BOTTOM - BASE})">{dock_icon(i)}</g></g>'
        )
        if i in RUNNING:
            css.append(keyframes(f"d{i}", df))
            css.append(f".d{i}{{animation:d{i} {DOCK_PERIOD}s linear 1.8s infinite}}")
            dots.append(f'<circle class="d{i}" cx="{bx:.1f}" cy="{TILE_BOTTOM + 6}" r="2" fill="#fff" fill-opacity=".75"/>')

    # pointer
    cf = []
    lo, hi = base_centers[0] - 60, base_centers[-1] + 60
    last = base_centers[0] - RADIUS
    for f, c, _ in layouts:
        x = c if c is not None else last
        last = x
        vis = 1 if (c is not None and lo <= c <= hi) else 0
        cf.append((f, f"transform:translate({x:.1f}px,392px);opacity:{vis}"))
    css.append(keyframes("cur", cf))

    # dock background (SMIL: x/width geometry)
    xs = ";".join(f"{l[2][2]:.2f}" for l in layouts)
    ws = ";".join(f"{l[2][3]:.2f}" for l in layouts)
    kt = ";".join(f"{f:.4f}" for f in frames)
    bx0, bw0 = dock_layout(None)[2:]
    dock_y, dock_h = TILE_BOTTOM - BASE - 10, BASE + 20

    # header chips
    chips = ["Rust", "Win32", "tiny-skia", "~1.3 MB", "No Electron", "MIT"]
    widths = [len(c) * 7.4 + 26 for c in chips]
    total = sum(widths) + 10 * (len(chips) - 1)
    x = CX - total / 2
    chip_svg = []
    for n, (c, w) in enumerate(zip(chips, widths)):
        chip_svg.append(
            f'<g class="rise" style="animation-delay:{0.75 + n * 0.06:.2f}s">'
            f'<rect x="{x:.1f}" y="276" width="{w:.1f}" height="26" rx="13" fill="#fff" fill-opacity=".06" stroke="#fff" stroke-opacity=".12"/>'
            f'<text x="{x + w / 2:.1f}" y="293.5" text-anchor="middle" font-size="13" fill="#B8C4D6">{c}</text></g>'
        )
        x += w + 10

    menu = [("Canopy", 700, 1), ("File", 400, .82), ("Edit", 400, .82), ("View", 400, .82), ("Window", 400, .82), ("Help", 400, .82)]
    mx, menu_svg = 44, []
    for label, wgt, op in menu:
        menu_svg.append(f'<text x="{mx}" y="20" font-size="13" font-weight="{wgt}" fill="#fff" fill-opacity="{op}">{label}</text>')
        mx += len(label) * 7.6 + (22 if wgt == 700 else 16)

    grads = "".join(
        f'<linearGradient id="ic{i}" x1="0" y1="0" x2="0" y2="46" gradientUnits="userSpaceOnUse"><stop stop-color="{a}"/><stop offset="1" stop-color="{b}"/></linearGradient>'
        for i, (a, b) in enumerate(ICON_GRADS)
    )

    style = f"""
text{{font-family:{FONT}}}
.rise{{animation:rise .9s {EASE_OUT} both}}
@keyframes rise{{from{{opacity:0;transform:translateY(14px)}}to{{opacity:1;transform:none}}}}
.pop{{transform-box:fill-box;transform-origin:center;animation:pop .7s cubic-bezier(.34,1.56,.64,1) both}}
@keyframes pop{{from{{opacity:0;transform:scale(.3)}}to{{opacity:1;transform:none}}}}
.arch{{transform-box:fill-box;transform-origin:center;animation:arch .8s {EASE_OUT} .15s both}}
@keyframes arch{{from{{opacity:0;transform:scaleX(.15)}}to{{opacity:1;transform:none}}}}
.bar{{animation:bar .8s {EASE_OUT} both}}
@keyframes bar{{from{{transform:translateY(-32px)}}to{{transform:none}}}}
.dockin{{animation:dockin 1s {EASE_OUT} .9s both}}
@keyframes dockin{{from{{transform:translateY(110px)}}to{{transform:none}}}}
.b1{{animation:b1 18s ease-in-out infinite}}.b2{{animation:b2 22s ease-in-out infinite}}.b3{{animation:b3 26s ease-in-out infinite}}
@keyframes b1{{50%{{transform:translate(140px,50px)}}}}
@keyframes b2{{50%{{transform:translate(-160px,-30px)}}}}
@keyframes b3{{50%{{transform:translate(90px,-60px)}}}}
.cur{{opacity:0;animation:cur {DOCK_PERIOD}s linear 1.8s infinite}}
.still{{display:none}}
{''.join(css)}
@media (prefers-reduced-motion:reduce){{*{{animation:none!important}}.cur,.live{{display:none}}.still{{display:inline}}}}
"""

    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" fill="none" role="img" aria-labelledby="svgTitle svgDesc">
<title id="svgTitle">Canopy</title>
<desc id="svgDesc">A clear-glass desktop shell for Windows 11, with a magnifying glass dock.</desc>
<defs>
<clipPath id="frame"><rect width="{W}" height="{H}" rx="22"/></clipPath>
<clipPath id="sq"><rect width="46" height="46" rx="12"/></clipPath>
<linearGradient id="bg" x1="0" y1="0" x2="0" y2="{H}" gradientUnits="userSpaceOnUse"><stop stop-color="#151A23"/><stop offset="1" stop-color="#0B0E14"/></linearGradient>
<filter id="blur" x="-60%" y="-60%" width="220%" height="220%"><feGaussianBlur stdDeviation="70"/></filter>
<pattern id="dots" width="22" height="22" patternUnits="userSpaceOnUse"><circle cx="1" cy="1" r="1" fill="#fff" fill-opacity=".05"/></pattern>
<linearGradient id="titleFill" x1="0" y1="150" x2="0" y2="216" gradientUnits="userSpaceOnUse"><stop stop-color="#fff"/><stop offset="1" stop-color="#B9DCFF"/></linearGradient>
<linearGradient id="shine" x1="420" y1="0" x2="780" y2="0" gradientUnits="userSpaceOnUse">
<stop offset="0" stop-color="#fff" stop-opacity="0"/><stop offset=".5" stop-color="#fff" stop-opacity=".9"/><stop offset="1" stop-color="#fff" stop-opacity="0"/>
<animateTransform attributeName="gradientTransform" type="translate" values="-500 0;-500 0;500 0;500 0" keyTimes="0;.55;.8;1" dur="7s" begin="1.2s" repeatCount="indefinite"/>
</linearGradient>
<linearGradient id="glass" x1="0" y1="{dock_y}" x2="0" y2="{dock_y + dock_h}" gradientUnits="userSpaceOnUse"><stop stop-color="#fff" stop-opacity=".16"/><stop offset="1" stop-color="#fff" stop-opacity=".07"/></linearGradient>
<linearGradient id="lbg" x1="16" y1="8" x2="112" y2="120" gradientUnits="userSpaceOnUse"><stop stop-color="#1E2430"/><stop offset="1" stop-color="#0D1117"/></linearGradient>
<linearGradient id="lrim" x1="16" y1="8" x2="112" y2="120" gradientUnits="userSpaceOnUse"><stop stop-color="#fff" stop-opacity=".34"/><stop offset=".5" stop-color="#64D2FF" stop-opacity=".18"/><stop offset="1" stop-color="#fff" stop-opacity=".08"/></linearGradient>
<linearGradient id="larch" x1="26" y1="30" x2="102" y2="62" gradientUnits="userSpaceOnUse"><stop stop-color="#64D2FF"/><stop offset=".5" stop-color="#0A84FF"/><stop offset="1" stop-color="#5E5CE6"/></linearGradient>
<linearGradient id="lta" x1="34" y1="54" x2="60" y2="80" gradientUnits="userSpaceOnUse"><stop stop-color="#64D2FF" stop-opacity=".95"/><stop offset="1" stop-color="#0A84FF" stop-opacity=".85"/></linearGradient>
<linearGradient id="ltb" x1="68" y1="54" x2="94" y2="80" gradientUnits="userSpaceOnUse"><stop stop-color="#0A84FF" stop-opacity=".9"/><stop offset="1" stop-color="#5E5CE6" stop-opacity=".9"/></linearGradient>
{grads}
</defs>
<style>{style}</style>
<g clip-path="url(#frame)">
<rect width="{W}" height="{H}" fill="url(#bg)"/>
<g filter="url(#blur)" opacity=".55">
<circle class="b1" cx="260" cy="160" r="190" fill="#0A84FF"/>
<circle class="b2" cx="960" cy="140" r="210" fill="#5E5CE6"/>
<circle class="b3" cx="640" cy="470" r="180" fill="#64D2FF" fill-opacity=".7"/>
</g>
<rect width="{W}" height="{H}" fill="url(#dots)"/>

<g class="bar">
<rect width="{W}" height="30" fill="#fff" fill-opacity=".07"/>
<rect y="29.5" width="{W}" height=".75" fill="#fff" fill-opacity=".1"/>
<g transform="translate(18 8)"><rect width="14" height="4" rx="2" fill="url(#larch)"/><rect y="6" width="6" height="6" rx="1.6" fill="#64D2FF"/><rect x="8" y="6" width="6" height="6" rx="1.6" fill="#0A84FF"/></g>
{''.join(menu_svg)}
<g transform="translate(1004 9)" stroke="#fff" stroke-width="1.6" stroke-linecap="round" fill="none"><path d="M0 4.5a11 11 0 0 1 15 0M2.6 7.5a7 7 0 0 1 9.8 0"/><circle cx="7.5" cy="10.6" r="1.1" fill="#fff" stroke="none"/></g>
<g transform="translate(1030 10)"><rect x=".5" y=".5" width="20" height="10" rx="3" stroke="#fff" stroke-opacity=".6"/><rect x="2.5" y="2.5" width="13" height="6" rx="1.5" fill="#fff"/><rect x="21.5" y="3.5" width="1.6" height="4" rx=".8" fill="#fff" fill-opacity=".6"/></g>
<text x="1182" y="20" text-anchor="end" font-size="13" fill="#fff" fill-opacity=".92">Mon 14 Dec  18:46</text>
</g>

<g transform="translate(558 54) scale(.65625)">
<rect class="pop" style="animation-delay:.05s" x="8" y="8" width="112" height="112" rx="28" fill="url(#lbg)" stroke="url(#lrim)" stroke-width="1.5"/>
<rect class="arch" x="26" y="28" width="76" height="14" rx="7" fill="url(#larch)" stroke="#fff" stroke-opacity=".28"/>
<rect class="pop" style="animation-delay:.3s" x="34" y="50" width="26" height="22" rx="6.5" fill="url(#lta)" stroke="#fff" stroke-opacity=".24"/>
<rect class="pop" style="animation-delay:.38s" x="68" y="50" width="26" height="22" rx="6.5" fill="url(#ltb)" stroke="#fff" stroke-opacity=".22"/>
<rect class="pop" style="animation-delay:.46s" x="34" y="78" width="26" height="22" rx="6.5" fill="#5E5CE6" fill-opacity=".82" stroke="#fff" stroke-opacity=".18"/>
<rect class="pop" style="animation-delay:.54s" x="68" y="78" width="26" height="22" rx="6.5" fill="#64D2FF" fill-opacity=".82" stroke="#fff" stroke-opacity=".24"/>
</g>

<g class="rise" style="animation-delay:.35s">
<text x="{CX}" y="212" text-anchor="middle" font-size="62" font-weight="700" letter-spacing="-1.5" fill="url(#titleFill)">Canopy</text>
<text class="live" x="{CX}" y="212" text-anchor="middle" font-size="62" font-weight="700" letter-spacing="-1.5" fill="url(#shine)" fill-opacity=".55">Canopy</text>
</g>
<text class="rise" style="animation-delay:.5s" x="{CX}" y="252" text-anchor="middle" font-size="21" fill="#C9D4E3">A clear-glass desktop shell for Windows 11</text>
{''.join(chip_svg)}

<g class="dockin">
<rect class="live" x="{bx0:.2f}" y="{dock_y}" width="{bw0:.2f}" height="{dock_h}" rx="22" fill="url(#glass)" stroke="#fff" stroke-opacity=".18">
<animate attributeName="x" values="{xs}" keyTimes="{kt}" dur="{DOCK_PERIOD}s" begin="1.8s" repeatCount="indefinite"/>
<animate attributeName="width" values="{ws}" keyTimes="{kt}" dur="{DOCK_PERIOD}s" begin="1.8s" repeatCount="indefinite"/>
</rect>
<rect class="still" x="{bx0:.2f}" y="{dock_y}" width="{bw0:.2f}" height="{dock_h}" rx="22" fill="url(#glass)" stroke="#fff" stroke-opacity=".18"/>
{''.join(tiles)}
{''.join(dots)}
<g class="cur"><path d="M0 0v18.5l4.4-4.1 3 6.6 2.9-1.3-3-6.5h6.1z" fill="#111" stroke="#fff" stroke-width="1.3" stroke-linejoin="round"/></g>
</g>
</g>
</svg>
"""


# --------------------------------------------------------------------------- launcher demo

def b64(path: Path) -> str:
    return "data:image/jpeg;base64," + base64.b64encode(path.read_bytes()).decode()


def build_launcher() -> str:
    WX, WY, WW, WH = 61, 34, 778, 538
    P = 10  # seconds per loop
    start_btn, stop_btn = (680, 111), (614, 111)  # window-local button centres
    rest_a, rest_b = (560, 470), (430, 330)

    def at(p):
        return f"transform:translate({WX + p[0] + 4}px,{WY + p[1] + 4}px)"

    # cursor path; easing between waypoints via per-keyframe timing function
    move = "animation-timing-function:cubic-bezier(.45,0,.2,1)"
    cursor = keyframes("cur", [
        (0.00, f"{at(rest_a)};{move}"),
        (0.08, f"{at(rest_a)};{move}"),
        (0.26, at(start_btn)),
        (0.30, f"{at(start_btn)} scale(1)"),
        (0.31, f"{at(start_btn)} scale(.82)"),
        (0.33, f"{at(start_btn)} scale(1);{move}"),
        (0.36, f"{at(start_btn)};{move}"),
        (0.47, f"{at(rest_b)};{move}"),
        (0.56, f"{at(rest_b)};{move}"),
        (0.72, at(stop_btn)),
        (0.77, f"{at(stop_btn)} scale(1)"),
        (0.78, f"{at(stop_btn)} scale(.82)"),
        (0.80, f"{at(stop_btn)} scale(1);{move}"),
        (0.84, f"{at(stop_btn)};{move}"),
        (1.00, at(rest_a)),
    ])

    def hl(cx, on, off):
        return keyframes(f"hl{cx}", [(0, "opacity:0"), (on - 0.02, "opacity:0"), (on, "opacity:1"),
                                     (off, "opacity:1"), (off + 0.02, "opacity:0"), (1, "opacity:0")])

    style = f"""
text{{font-family:{FONT}}}
{cursor}
.cur{{animation:cur {P}s infinite}}
@keyframes run{{0%,31.5%{{opacity:0}}34.5%,79.5%{{opacity:1}}82.5%,100%{{opacity:0}}}}
.run{{animation:run {P}s linear infinite}}
{hl(680, 0.26, 0.32)}
{hl(614, 0.72, 0.785)}
.h1{{animation:hl680 {P}s linear infinite}}.h2{{animation:hl614 {P}s linear infinite}}
@keyframes rip{{0%{{opacity:0;transform:scale(.2)}}1%{{opacity:.55;transform:scale(.2)}}9%{{opacity:0;transform:scale(1)}}100%{{opacity:0;transform:scale(1)}}}}
.r1,.r2{{transform-box:fill-box;transform-origin:center;opacity:0}}
.r1{{animation:rip {P}s ease-out {P * 0.31:.2f}s infinite}}.r2{{animation:rip {P}s ease-out {P * 0.78:.2f}s infinite}}
@keyframes capA{{0%,31.5%{{opacity:1}}34.5%,79.5%{{opacity:0}}82.5%,100%{{opacity:1}}}}
.capA{{animation:capA {P}s linear infinite}}
@media (prefers-reduced-motion:reduce){{*{{animation:none!important}}.cur,.r1,.r2,.h1,.h2{{display:none}}}}
"""

    sx, sy = WX + start_btn[0], WY + start_btn[1]
    tx, ty = WX + stop_btn[0], WY + stop_btn[1]
    return f"""<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 900 640" width="900" height="640" fill="none" role="img" aria-labelledby="svgTitle svgDesc">
<title id="svgTitle">Canopy Launcher</title>
<desc id="svgDesc">Clicking Start Canopy launches the shell; clicking Stop shuts it down.</desc>
<defs>
<clipPath id="win"><rect x="{WX}" y="{WY}" width="{WW}" height="{WH}" rx="11"/></clipPath>
<radialGradient id="glow" cx="450" cy="300" r="430" gradientUnits="userSpaceOnUse"><stop stop-color="#0A84FF" stop-opacity=".28"/><stop offset=".6" stop-color="#5E5CE6" stop-opacity=".08"/><stop offset="1" stop-color="#5E5CE6" stop-opacity="0"/></radialGradient>
<filter id="shadow" x="-10%" y="-10%" width="120%" height="125%"><feDropShadow dx="0" dy="18" stdDeviation="20" flood-color="#000" flood-opacity=".45"/></filter>
</defs>
<style>{style}</style>
<ellipse cx="450" cy="300" rx="440" ry="300" fill="url(#glow)"/>
<rect x="{WX}" y="{WY}" width="{WW}" height="{WH}" rx="11" fill="#14171d" filter="url(#shadow)"/>
<g clip-path="url(#win)">
<image x="{WX}" y="{WY}" width="{WW}" height="{WH}" xlink:href="{b64(ASSETS / 'launcher-stopped.jpg')}"/>
<rect class="h1" x="{sx - 59}" y="{sy - 15}" width="118" height="30" rx="7" fill="#fff" fill-opacity=".16" opacity="0"/>
<image class="run" x="{WX}" y="{WY}" width="{WW}" height="{WH}" opacity="0" xlink:href="{b64(ASSETS / 'launcher-running.jpg')}"/>
<rect class="h2" x="{tx - 39}" y="{ty - 15}" width="78" height="30" rx="7" fill="#fff" fill-opacity=".12" opacity="0"/>
<circle class="r1" cx="{sx}" cy="{sy}" r="46" fill="#64D2FF"/>
<circle class="r2" cx="{tx}" cy="{ty}" r="40" fill="#FF6961"/>
</g>
<rect x="{WX + .5}" y="{WY + .5}" width="{WW - 1}" height="{WH - 1}" rx="10.5" stroke="#fff" stroke-opacity=".12"/>
<g transform="translate(450 606)">
<rect x="-128" y="-17" width="256" height="34" rx="17" fill="#1b1f27" stroke="#fff" stroke-opacity=".12"/>
<g class="capA"><circle cx="-98" cy="0" r="4.5" fill="#8E8E93"/><text x="-84" y="5" font-size="14" fill="#C9D1DC">Shell stopped · click to start</text></g>
<g class="run" opacity="0"><circle cx="-98" cy="0" r="4.5" fill="#30D158"><animate attributeName="r" values="4.5;6;4.5" dur="1.6s" repeatCount="indefinite"/></circle><text x="-84" y="5" font-size="14" fill="#C9D1DC">Dock · Menu Bar · Spotlight live</text></g>
</g>
<g class="cur" style="transform:translate({WX + rest_a[0] + 4}px,{WY + rest_a[1] + 4}px)"><path d="M0 0v20l4.8-4.5 3.3 7.2 3.2-1.4-3.3-7.1h6.7z" fill="#111" stroke="#fff" stroke-width="1.4" stroke-linejoin="round"/></g>
</svg>
"""


def main() -> None:
    (ASSETS / "hero-banner.svg").write_text(build_hero(), encoding="utf-8")
    (ASSETS / "launcher-demo.svg").write_text(build_launcher(), encoding="utf-8")
    for name in ("hero-banner.svg", "launcher-demo.svg"):
        print(f"{name}: {(ASSETS / name).stat().st_size / 1024:.1f} KB")


if __name__ == "__main__":
    main()
