#!/usr/bin/env python3
"""Makes the logo files oppas uses from the two originals in resources/logo/:

- oppas-mark.png: the light logo's ink as white over transparency, cropped, for drawing in the
  theme's colours (the hub's home page, the lock screen);
- oppas.png: a 512 px rounded square of the dark logo's symbol, the session's icon.

Run it again after changing oppas-light.png or oppas-dark.png (needs Pillow).
"""

from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

LOGO = Path(__file__).resolve().parent.parent / "resources" / "logo"


def mark() -> None:
    light = Image.open(LOGO / "oppas-light.png").convert("L")
    background = light.getpixel((8, 8))
    ink = light.getextrema()[0]
    # How far each pixel is from the background towards the ink.
    span = max(background - ink, 1)
    alpha = light.point(lambda v: max(0, min(255, round((background - v) * 255 / span))))
    alpha = alpha.point(lambda v: 0 if v < 12 else v)
    left, top, right, bottom = alpha.getbbox()
    pad = 8
    alpha = alpha.crop((left - pad, top - pad, right + pad, bottom + pad))
    white = Image.new("RGBA", alpha.size, (255, 255, 255, 0))
    white.putalpha(alpha)
    white.save(LOGO / "oppas-mark.png", optimize=True)


def icon() -> None:
    dark = Image.open(LOGO / "oppas-dark.png").convert("RGB")
    background = dark.getpixel((8, 8))
    ink = ImageChops.difference(dark, Image.new("RGB", dark.size, background)).convert("L").point(lambda v: 255 if v > 90 else 0)
    # Rows with ink (more than a few specks of the background's grain), in bands: the last band
    # is the word, the ones above it the symbol.
    width = dark.width
    rows = [y for y in range(dark.height) if ink.crop((0, y, width, y + 1)).histogram()[255] > 6]
    bands = [[rows[0], rows[0]]]
    for y in rows[1:]:
        if y - bands[-1][1] > 12:
            bands.append([y, y])
        else:
            bands[-1][1] = y
    symbol_bottom = bands[-2][1] if len(bands) > 1 else bands[-1][1]
    left, top, right, bottom = ink.crop((0, 0, dark.width, symbol_bottom + 1)).getbbox()
    side = round(max(right - left, bottom - top) * 1.3)
    cx, cy = (left + right) // 2, (top + bottom) // 2
    square = Image.new("RGB", (side, side), background)
    x0, y0 = cx - side // 2, cy - side // 2
    # Only what's inside the picture; the background colour fills the rest.
    inside = (max(x0, 0), max(y0, 0), min(x0 + side, dark.width), min(y0 + side, symbol_bottom + 8))
    square.paste(dark.crop(inside), (inside[0] - x0, inside[1] - y0))
    square = square.resize((512, 512), Image.LANCZOS).convert("RGBA")
    corners = Image.new("L", (512, 512), 0)
    ImageDraw.Draw(corners).rounded_rectangle((0, 0, 511, 511), radius=112, fill=255)
    square.putalpha(corners)
    square.save(LOGO / "oppas.png", optimize=True)


if __name__ == "__main__":
    mark()
    icon()
