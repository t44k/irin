#!/usr/bin/env python3
"""Draws the rini logo and makes every file rini uses from it, in resources/logo/:

- rini-light.svg, rini-dark.svg: the logo as vectors (the sources);
- rini-light.png, rini-dark.png: the same at 1536x1024, for the README;
- rini-mark.png: the logo's ink as white over transparency, cropped, drawn in the theme's
  colours (the hub's home page, the lock screen);
- rini.png: a 512 px rounded square of the symbol alone, the session's icon.

The symbol is rini's layout: the rail, a column of boards (the one up upright, the ones above
and below it tilted away, as the rail's previews are), standing behind hills that sweep out to
both sides, for the workspaces lying beside each other: niri with its two ways swapped, as the
name swaps its two halves. The word is drawn as strokes, its i-dots little boards.

Needs pycairo. Run it again after changing the drawing.
"""

import math
from pathlib import Path

import cairo

LOGO = Path(__file__).resolve().parent.parent / "resources" / "logo"

LIGHT_BG = (0xE7 / 255, 0xD7 / 255, 0xF9 / 255)
LIGHT_INK = (0x4C / 255, 0x16 / 255, 0x69 / 255)
DARK_BG = (0x21 / 255, 0x02 / 255, 0x14 / 255)
CREAM = (0xFB / 255, 0xF3 / 255, 0xDF / 255)
PINK = (0xDC / 255, 0x9A / 255, 0xAC / 255)

W, H = 1536, 1024
STROKE = 22.0
# The gap of background round a shape where it passes in front of another.
GAP = 9.0


def rounded_rect(cr, x, y, w, h, r):
    cr.new_sub_path()
    cr.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    cr.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    cr.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    cr.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    cr.close_path()


def trapezoid(cr, cx, y, w_top, w_bottom, h, r):
    """A board seen tilted: its near edge wider, its corners rounded."""
    pts = [(cx - w_top / 2, y), (cx + w_top / 2, y), (cx + w_bottom / 2, y + h), (cx - w_bottom / 2, y + h)]

    def toward(a, b, d):
        dx, dy = b[0] - a[0], b[1] - a[1]
        length = math.hypot(dx, dy) or 1.0
        return (a[0] + dx / length * d, a[1] + dy / length * d)

    cr.new_sub_path()
    for i, corner in enumerate(pts):
        before, after = pts[i - 1], pts[(i + 1) % len(pts)]
        a, b = toward(corner, before, r), toward(corner, after, r)
        if i == 0:
            cr.move_to(*a)
        else:
            cr.line_to(*a)
        cr.curve_to(*corner, *corner, *b)
    cr.close_path()


def hill_path(cr, x0, x1, y, lift, thick):
    """A crescent from x0 to x1, its top `lift` above y and `thick` at its middle."""
    mx = (x0 + x1) / 2
    cr.move_to(x0, y)
    cr.curve_to(x0 + (mx - x0) * 0.6, y - lift, mx + (x1 - mx) * 0.4, y - lift, x1, y)
    cr.curve_to(mx + (x1 - mx) * 0.4, y - lift + thick, x0 + (mx - x0) * 0.6, y - lift + thick, x0, y)
    cr.close_path()


def outline(cr, shape, color, bg):
    """A board's outline, hiding what's behind it, with a gap of the background round it."""
    shape()
    cr.set_source_rgba(*bg)
    cr.fill_preserve()
    cr.set_line_width(STROKE + 2 * GAP)
    cr.stroke()
    shape()
    cr.set_source_rgba(*color)
    cr.set_line_width(STROKE)
    cr.stroke()


def hill(cr, x0, x1, y, lift, thick, color, bg):
    """A filled hill with a gap of the background round it."""
    hill_path(cr, x0, x1, y, lift, thick)
    cr.set_source_rgba(*bg)
    cr.set_line_width(2 * GAP)
    cr.stroke()
    hill_path(cr, x0, x1, y, lift, thick)
    cr.set_source_rgba(*color)
    cr.fill()


def symbol(cr, cx, cy, ink, accent, bg):
    """The rail behind the hills, centred on `cx`, the upright board's middle at `cy`."""
    cr.set_line_join(cairo.LINE_JOIN_ROUND)
    up_w, up_h, tilt_h, gap = 270.0, 172.0, 66.0, 38.0
    top = cy - up_h / 2
    # Above the board that's up, tilted away (wider at its near edge, the bottom); below it, the
    # other way round.
    outline(cr, lambda: trapezoid(cr, cx, top - gap - tilt_h, 160, 222, tilt_h, 14), accent, bg)
    outline(cr, lambda: rounded_rect(cr, cx - up_w / 2, top, up_w, up_h, 22), ink, bg)
    outline(cr, lambda: trapezoid(cr, cx, top + up_h + gap, 222, 160, tilt_h, 14), accent, bg)
    # The hills, each lower and wider: the workspaces to either side.
    base = top + up_h + gap
    hill(cr, cx - 250, cx + 250, base + 96, 44, 24, ink, bg)
    hill(cr, cx - 335, cx + 335, base + 142, 62, 32, ink, bg)
    hill(cr, cx - 415, cx + 415, base + 192, 78, 40, ink, bg)


SYMBOL_BOX = (-415.0, -86.0 - 38.0 - 66.0, 415.0, 86.0 + 38.0 + 192.0)
"""The symbol's extent around (cx, cy): left, top, right, bottom (strokes not counted)."""


def wordmark(cr, cx, baseline, ink, dot):
    """"rini" as strokes with flat ends: the r's shoulder and the n's arch are arcs, the
    i-dots little rounded boards."""
    x_height, s = 118.0, 30.0
    gap, arch, reach = 42.0, 52.0, 52.0
    word = "rini"
    widths = [{"i": s, "r": s + reach, "n": 2 * arch + s}[letter] for letter in word]
    x = cx - (sum(widths) + (len(word) - 1) * gap) / 2
    top = baseline - x_height
    cr.set_line_width(s)
    cr.set_line_cap(cairo.LINE_CAP_BUTT)

    def stem(sx):
        cr.set_source_rgba(*ink)
        cr.move_to(sx, top)
        cr.line_to(sx, baseline)
        cr.stroke()

    def idot(sx):
        size = s * 1.15
        cr.set_source_rgba(*dot)
        rounded_rect(cr, sx - size / 2, top - 30 - size, size, size, size * 0.28)
        cr.fill()

    for i, letter in enumerate(word):
        sx = x + s / 2
        if letter == "i":
            stem(sx)
            idot(sx)
        elif letter == "r":
            stem(sx)
            cr.set_source_rgba(*ink)
            cr.arc(sx + reach, top + reach, reach, math.pi, 1.5 * math.pi)
            cr.line_to(sx + reach + 8, top)
            cr.stroke()
        else:
            right = sx + 2 * arch
            stem(sx)
            cr.set_source_rgba(*ink)
            cr.move_to(right, baseline)
            cr.line_to(right, top + arch)
            cr.arc_negative(sx + arch, top + arch, arch, 0, math.pi)
            cr.stroke()
        x += widths[i] + gap


def logo(cr, ink, accent, bg):
    """The whole logo on a W x H canvas: the symbol over the word."""
    cy = 322.0
    symbol(cr, W / 2, cy, ink, accent, bg)
    wordmark(cr, W / 2, 892.0, ink, accent)


def palette(dark):
    if dark:
        return (*CREAM, 1.0), (*PINK, 1.0), (*DARK_BG, 1.0)
    return (*LIGHT_INK, 1.0), (*LIGHT_INK, 1.0), (*LIGHT_BG, 1.0)


def full(dark):
    """The logo on its background, as SVG and PNG."""
    name = "rini-dark" if dark else "rini-light"
    ink, accent, bg = palette(dark)
    for surface, path in [(cairo.SVGSurface(str(LOGO / f"{name}.svg"), W, H), None), (cairo.ImageSurface(cairo.FORMAT_RGB24, W, H), LOGO / f"{name}.png")]:
        cr = cairo.Context(surface)
        cr.set_source_rgba(*bg)
        cr.paint()
        logo(cr, ink, accent, bg)
        if path:
            surface.write_to_png(str(path))
        surface.finish()


def mark():
    """The ink alone in white (the gaps cut out), cropped with a little room."""
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, W, H)
    cr = cairo.Context(surface)
    white, clear = (1.0, 1.0, 1.0, 1.0), (0.0, 0.0, 0.0, 0.0)
    cr.set_operator(cairo.OPERATOR_SOURCE)
    logo(cr, white, white, clear)
    surface.flush()
    stride, data = surface.get_stride(), surface.get_data()
    rows = [y for y in range(H) if any(data[y * stride + x * 4 + 3] for x in range(0, W, 2))]
    cols = [x for x in range(W) if any(data[y * stride + x * 4 + 3] for y in range(rows[0], rows[-1] + 1, 2))]
    pad = 8
    x0, y0, x1, y1 = cols[0] - pad, rows[0] - pad, cols[-1] + pad, rows[-1] + pad
    out = cairo.ImageSurface(cairo.FORMAT_ARGB32, x1 - x0, y1 - y0)
    oc = cairo.Context(out)
    oc.set_source_surface(surface, -x0, -y0)
    oc.paint()
    out.write_to_png(str(LOGO / "rini-mark.png"))


def icon(size=512):
    """The symbol alone, dark, on a rounded square."""
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    cr = cairo.Context(surface)
    rounded_rect(cr, 0, 0, size, size, size * 0.22)
    cr.clip()
    ink, accent, bg = palette(True)
    cr.set_source_rgba(*bg)
    cr.paint()
    left, top, right, bottom = SYMBOL_BOX
    extent = max(right - left, bottom - top) + 2 * STROKE
    k = size * 0.88 / extent
    cr.translate(size / 2, size / 2)
    cr.scale(k, k)
    cr.translate(0, -(top + bottom) / 2)
    symbol(cr, 0.0, 0.0, ink, accent, bg)
    surface.write_to_png(str(LOGO / "rini.png"))


if __name__ == "__main__":
    full(False)
    full(True)
    mark()
    icon()
