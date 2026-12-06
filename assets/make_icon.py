"""Draws Shoko's icon (the drawer chest) at every size Windows wants. Needs Pillow."""
from pathlib import Path

from PIL import Image, ImageDraw

ACCENT, IRON, PAPER = (0xC4, 0x3D, 0x1F), (0x3A, 0x1B, 0x12), (0xF3, 0xE2, 0xCB)


def chest(px):
    k = 8
    img = Image.new("RGBA", (px * k, px * k))
    d = ImageDraw.Draw(img)
    s = px * k / 100

    def box(x, y, w, h, r, color):
        d.rounded_rectangle([x * s, y * s, (x + w) * s - 1, (y + h) * s - 1], r * s, fill=color)

    small = px <= 24
    if not small:
        for x in (16, 72):
            box(x, 90, 12, 8, 2, tuple((a + b) // 2 for a, b in zip(ACCENT, IRON)))
    box(3, 3, 94, 94 if small else 90, 13, ACCENT)
    for i in range(3):
        y, h = (12 + i * 27.5, 21) if small else (12 + i * 26, 20)
        box(13, y, 74, h, 4, PAPER)
        r = 6 if small else 4.4
        d.ellipse([(50 - r) * s, (y + h / 2 - r) * s, (50 + r) * s, (y + h / 2 + r) * s], fill=IRON)
    return img.resize((px, px), Image.LANCZOS)


out = Path(__file__).parent / "icon"
out.mkdir(exist_ok=True)
for px in (16, 20, 24, 32, 40, 48, 64, 256):
    chest(px).save(out / f"{px}.png")
(out / "64.rgba").write_bytes(chest(64).tobytes())
