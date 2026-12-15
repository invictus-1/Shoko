"""Draws Shoko's icon (Archive drawers) at every size Windows wants. Needs Pillow.

The design is `icon/icon.svg`, and `icon/small.svg` for 24 px and under (no rim, no gold labels, so the
drawers stay clear). The pictures in `icon/` were made from those in a browser; this draws the same shapes
and comes within a shade of them. Give a folder to write somewhere else than `icon/`.
"""
import sys
from pathlib import Path

from PIL import Image, ImageDraw

PLATE = ((0x54, 0x24, 0x19), (0x27, 0x0D, 0x10))
BODY = ((0xFF, 0xAD, 0x75), (0xED, 0x5C, 0x3A))
LID, DRAWER, PULL, GOLD = (0xFF, 0x91, 0x62), (0xFF, 0xF3, 0xD9), (0x6B, 0x2D, 0x1F), (0xFF, 0xDB, 0x78)


def icon(px):
    small = px <= 24
    k = 8
    size = px * k
    s = size / 64
    img = Image.new("RGBA", (size, size))

    def shape(x, y, w, h, r):
        mask = Image.new("L", (size, size))
        ImageDraw.Draw(mask).rounded_rectangle([x * s, y * s, (x + w) * s - 1, (y + h) * s - 1], r * s, fill=255)
        return mask

    def box(x, y, w, h, r, color):
        img.paste(Image.new("RGBA", (size, size), color + (255,)), mask=shape(x, y, w, h, r))

    def fade(x, y, w, h, r, colors):
        # Top to bottom, as the SVG's linearGradient with x2="0" y2="1".
        (a, b), tall = colors, max(1, round(h * s))
        strip = Image.new("RGBA", (1, tall))
        for i in range(tall):
            t = i / max(1, tall - 1)
            strip.putpixel((0, i), tuple(round(p + (q - p) * t) for p, q in zip(a, b)) + (255,))
        layer = Image.new("RGBA", (size, size))
        layer.paste(strip.resize((max(1, round(w * s)), tall)), (round(x * s), round(y * s)))
        img.paste(layer, mask=shape(x, y, w, h, r))

    fade(0, 0, 64, 64, 14, PLATE)
    if not small:
        rim = Image.new("L", (size, size))
        ImageDraw.Draw(rim).rounded_rectangle([0, 0, size - 1, size - 1], 14 * s, outline=61, width=round(1.3 * s))
        img.paste(Image.new("RGBA", (size, size), (255, 255, 255, 255)), mask=rim)
    fade(6, 9, 52, 46, 5, BODY)
    for y in (14, 34):
        box(11, y, 42, 16, 2, DRAWER)
        box(24, y + 4, 16, 7, 2, PULL)
        if not small:
            box(27, y + 6, 10, 3, 1, GOLD)
    box(3, 7, 58, 6, 3, LID)
    return img.resize((px, px), Image.LANCZOS)


out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "icon"
out.mkdir(exist_ok=True)
for px in (16, 20, 24, 32, 40, 48, 64, 256):
    icon(px).save(out / f"{px}.png")
(out / "64.rgba").write_bytes(icon(64).tobytes())
