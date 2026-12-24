"""Regenerate the SeaVoice app icon (taskbar / window / tray / installer).

The old icon only shipped 32/48/128/256 frames and its five waveform bars were
drawn at fractional positions with slightly uneven widths/heights. Windows
renders the taskbar at 24px (100%), 30px (125%), 36px (150%) ... so it had to
down-sample the 32/48 frames and the bars smeared into a grey blob.

This script draws every frame natively at its target size with the bars
snapped to the pixel grid (integer x/width, symmetric integer heights), so the
bars stay crisp and evenly spaced at every DPI.

Usage:  python scripts/gen_app_icon.py
Writes: apps/desktop/src-tauri/icons/{icon.ico,icon.png,128x128.png,32x32.png}
"""
from __future__ import annotations

import math
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "apps" / "desktop" / "src-tauri" / "icons"

ICO_SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 128, 256]
SS = 8  # supersampling factor for anti-aliased curves

# Palette sampled from the original artwork.
TOP_LEFT = (178, 250, 244)
BOTTOM_RIGHT = (58, 168, 170)
HIGHLIGHT = (215, 255, 255)
BORDER = (160, 242, 236)
BAR = (15, 49, 52)

# Bar heights relative to the tallest (centre) bar. Symmetric on purpose.
BAR_PROFILE = [0.38, 0.70, 1.0, 0.70, 0.38]

# Hand-tuned (bar width, gap) for taskbar sizes where the heuristic picks
# bars that look too thin next to the neighbouring DPI frames.
BAR_OVERRIDES = {36: (3, 2), 40: (3, 2)}


def _lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))


def _tile_box(s: int) -> tuple[int, int, int, int]:
    m = max(1, round(s * 0.0625))
    return m, m, s - m, s - m


def _pick_bar_metrics(s: int) -> tuple[int, int]:
    """Integer bar width/gap closest to the reference proportions.

    Reference (256px artwork): bar ~= 7.2% of size, gap ~= 4.3%.
    Same parity as `s` keeps the centre bar exactly centred; odd widths are
    still allowed (0.5px off-centre) when they are a much better fit.
    """
    if s in BAR_OVERRIDES:
        return BAR_OVERRIDES[s]
    tw, tg = 0.072 * s, 0.043 * s
    x0, _, x1, _ = _tile_box(s)
    inner = x1 - x0
    best = None
    for w in range(1, max(2, round(tw) + 3)):
        for g in range(1, max(2, round(tg) + 3)):
            span = 5 * w + 4 * g
            if span > inner - 2 * max(2, round(s * 0.12)):
                continue
            err = abs(w - tw) / max(tw, 1) + abs(g - tg) / max(tg, 1)
            err += abs(span - 0.535 * s) / (0.535 * s)
            if (s - w) % 2:
                err += 0.35  # centre bar would sit on a half pixel
            if w < g:
                err += 0.5  # bars must read heavier than the gaps
            if best is None or err < best[0]:
                best = (err, w, g)
    if best is None:
        return 1, 1
    return best[1], best[2]


def _bar_rects(s: int):
    w, g = _pick_bar_metrics(s)
    span = 5 * w + 4 * g
    left = (s - span) // 2
    max_h = max(5, round(s * 0.5))
    rects = []
    for i, frac in enumerate(BAR_PROFILE):
        h = max(2, round(max_h * frac))
        if (s - h) % 2:  # same parity as the canvas -> exact vertical centre
            h += 1 if h < max_h else -1
        top = (s - h) // 2
        x = left + i * (w + g)
        rects.append((x, top, x + w, top + h))
    return rects, w


def _tile_layer(s: int) -> Image.Image:
    big = s * SS
    x0, y0, x1, y1 = (v * SS for v in _tile_box(s))
    radius = round((x1 - x0) * 0.24)

    # Diagonal gradient + soft top-left highlight.
    grad = Image.new("RGB", (big, big))
    px = grad.load()
    hx, hy = x0 + (x1 - x0) * 0.28, y0 + (y1 - y0) * 0.22
    hr = (x1 - x0) * 0.55
    for y in range(big):
        for x in range(big):
            t = min(1.0, max(0.0, ((x - x0) + (y - y0)) / (2 * (x1 - x0))))
            c = _lerp(TOP_LEFT, BOTTOM_RIGHT, t)
            d = math.hypot(x - hx, y - hy) / hr
            if d < 1.0 and s >= 32:
                k = (1 - d) ** 2 * 0.45
                c = _lerp(c, HIGHLIGHT, k)
            px[x, y] = c

    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle((x0, y0, x1 - 1, y1 - 1), radius, fill=255)
    tile = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    tile.paste(grad, (0, 0), mask)

    # Thin light rim (1 device pixel), only where it helps (>=24px).
    if s >= 24:
        rim = Image.new("L", (big, big), 0)
        d = ImageDraw.Draw(rim)
        d.rounded_rectangle((x0, y0, x1 - 1, y1 - 1), radius, outline=255, width=SS)
        rim_rgba = Image.new("RGBA", (big, big), BORDER + (0,))
        rim_rgba.putalpha(rim.point(lambda v: int(v * 0.85)))
        tile = Image.alpha_composite(tile, rim_rgba)
    return tile.resize((s, s), Image.LANCZOS)


def render(s: int) -> Image.Image:
    img = _tile_layer(s)
    rects, w = _bar_rects(s)
    if s >= 64:
        # Large frames: draw bars supersampled with gently rounded ends.
        big = Image.new("RGBA", (s * SS, s * SS), (0, 0, 0, 0))
        d = ImageDraw.Draw(big)
        r = round(w * SS * 0.22)
        for x0, y0, x1, y1 in rects:
            d.rounded_rectangle((x0 * SS, y0 * SS, x1 * SS - 1, y1 * SS - 1), r, fill=BAR + (255,))
        if s >= 128:  # subtle depth shadow under the bars
            sh = big.split()[3].filter(ImageFilter.GaussianBlur(SS * s / 128))
            shadow = Image.new("RGBA", big.size, (8, 60, 62, 0))
            shadow.putalpha(sh.point(lambda v: int(v * 0.25)))
            shadow = shadow.transform(big.size, Image.AFFINE, (1, 0, 0, 0, 1, -SS * s / 128))
            img = Image.alpha_composite(img, shadow.resize((s, s), Image.LANCZOS))
        img = Image.alpha_composite(img, big.resize((s, s), Image.LANCZOS))
    else:
        # Small frames: hard pixel-aligned rectangles -> perfectly crisp.
        d = ImageDraw.Draw(img)
        for x0, y0, x1, y1 in rects:
            d.rectangle((x0, y0, x1 - 1, y1 - 1), fill=BAR + (255,))
    return img


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    frames = {s: render(s) for s in ICO_SIZES}
    for s in ICO_SIZES:
        rects, w = _bar_rects(s)
        print(f"{s:>3}px  bar w={w}  rects={rects}")
    frames[256].save(OUT / "icon.ico", format="ICO", sizes=[(s, s) for s in ICO_SIZES],
                     append_images=[frames[s] for s in ICO_SIZES if s != 256])
    frames[256].save(OUT / "icon.png")
    frames[128].save(OUT / "128x128.png")
    frames[32].save(OUT / "32x32.png")
    print("wrote", OUT)


if __name__ == "__main__":
    main()
