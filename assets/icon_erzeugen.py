#!/usr/bin/env python3
"""Zeichnet das Programmsymbol (Papierblatt mit Säulendiagramm) in allen Größen.

Aufruf im Projektordner:  python3 assets/icon_erzeugen.py   (benötigt pycairo)
Ergebnis: assets/printstat.ico und assets/printstat.png
"""

import io
import math
import struct
from pathlib import Path

import cairo

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
ACCENT = (31 / 255, 78 / 255, 121 / 255)


def rounded_rect(c, x, y, w, h, r):
    c.new_sub_path()
    c.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    c.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    c.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    c.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    c.close_path()


def draw(size):
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    c = cairo.Context(surface)
    c.scale(size / 256, size / 256)
    small = size < 32

    c.set_source_rgb(*ACCENT)
    rounded_rect(c, 4, 4, 248, 248, 48)
    c.fill()

    # Papierblatt mit umgeknickter Ecke
    left, top, right, bottom, fold = (48, 28, 208, 228, 48)
    c.set_source_rgb(1, 1, 1)
    c.move_to(left, top)
    c.line_to(right - fold, top)
    c.line_to(right, top + fold)
    c.line_to(right, bottom)
    c.line_to(left, bottom)
    c.close_path()
    c.fill()
    c.set_source_rgb(0.68, 0.77, 0.86)
    c.move_to(right - fold, top)
    c.line_to(right - fold, top + fold)
    c.line_to(right, top + fold)
    c.close_path()
    c.fill()

    # Zwei Textzeilen oben (in kleinen Größen weglassen)
    if not small:
        c.set_source_rgb(0.62, 0.66, 0.71)
        for y, w in ((52, 76), (72, 56)):
            c.rectangle(68, y, w, 10)
            c.fill()

    # Säulendiagramm: die Statistik
    c.set_source_rgb(*ACCENT)
    baseline = 208
    balken = ((70, 40), (106, 78), (142, 58), (178, 100)) if not small else ((66, 56), (100, 96), (134, 76), (168, 124))
    breite = 26 if not small else 30
    for x, h in balken:
        c.rectangle(x - 2, baseline - h, breite, h)
        c.fill()
    surface.flush()
    return surface


def png(surface):
    buf = io.BytesIO()
    surface.write_to_png(buf)
    return buf.getvalue()


def dib(surface):
    """32-Bit-Bitmap für das ICO-Format (unten nach oben, BGRA, nicht vormultipliziert)."""
    size, stride = surface.get_width(), surface.get_stride()
    data = bytes(surface.get_data())
    pixels = bytearray()
    for y in range(size - 1, -1, -1):
        row = data[y * stride : y * stride + size * 4]
        for x in range(size):
            b, g, r, a = row[x * 4 : x * 4 + 4]  # cairo: vormultipliziert
            if a:
                b, g, r = (min(255, (v * 255 + a // 2) // a) for v in (b, g, r))
            pixels += bytes((b, g, r, a))
    mask = bytes(((size + 31) // 32) * 4 * size)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixels), 0, 0, 0, 0)
    return header + bytes(pixels) + mask


def main():
    out = Path(__file__).parent
    images = [(s, png(draw(s)) if s >= 256 else dib(draw(s))) for s in SIZES]
    offset = 6 + 16 * len(images)
    directory = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    for size, data in images:
        dim = size % 256
        directory += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    (out / "printstat.ico").write_bytes(bytes(directory) + b"".join(d for _, d in images))
    (out / "printstat.png").write_bytes(png(draw(256)))


if __name__ == "__main__":
    main()
