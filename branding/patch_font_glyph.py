#!/usr/bin/env python3
"""Replace the logo glyph (U+E500) in the bundled UI fonts with the ZischT glyph.

Upstream patched its own mark into every bundled Roboto file at U+E500; the
terminal prints that codepoint in front of the agent's "working" status text.
This script overwrites the outline of that one glyph with the ZT glyph (the
same two polygons as branding/glyph.svg), keeps its advance width and box, and
renames it from warpLogo to zischtLogo. Nothing else in the font changes.

The fonts are Roboto, under the SIL Open Font License 1.1 (see the LICENSE.txt
next to them). The licence allows modified versions; they stay under the OFL
and keep its copyright notice. No Reserved Font Name is declared, so the files
keep their names.

Needs the fontTools package (Debian: python3-fonttools). Usage:
    patch_font_glyph.py OUT_DIR FONT.ttf [FONT.ttf ...]
"""
import os
import sys

from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

CODEPOINT = 0xE500
NEW_NAME = "zischtLogo"
# branding/glyph.svg, 24 x 24 view box, y pointing down.
POLYGONS = [
    [(3.29, 4.38), (23.4, 4.38), (22.83, 7.63), (14.58, 7.63), (5.67, 16.37),
     (13.04, 16.37), (12.47, 19.62), (0.6, 19.62), (1.17, 16.37), (10.09, 7.63),
     (2.71, 7.63)],
    [(17.33, 7.63), (20.58, 7.63), (18.46, 19.62), (15.22, 19.62)],
]


def area(points):
    pairs = zip(points, points[1:] + points[:1])
    return sum(x0 * y1 - x1 * y0 for (x0, y0), (x1, y1) in pairs) / 2


def patch(path, out_dir):
    font = TTFont(path, recalcBBoxes=False)
    old_name = font.getBestCmap()[CODEPOINT]
    order = font.getGlyphOrder()
    if old_name != NEW_NAME:
        order[order.index(old_name)] = NEW_NAME
        # Reopen and read the tables that hold glyph names under the new name.
        # Every other table is never read and is written back byte for byte.
        font = TTFont(path, recalcBBoxes=False)
        font.setGlyphOrder(order)
        font["post"].extraNames = []   # rebuilt from the glyph order when saving
        font.setGlyphOrder(order)
    glyf, hmtx = font["glyf"], font["hmtx"]
    old = glyf[NEW_NAME]
    box_w, box_h = old.xMax - old.xMin, old.yMax - old.yMin
    xs = [x for poly in POLYGONS for x, _ in poly]
    ys = [y for poly in POLYGONS for _, y in poly]
    scale = min(box_w / (max(xs) - min(xs)), box_h / (max(ys) - min(ys)))
    off_x = old.xMin + (box_w - scale * (max(xs) - min(xs))) / 2
    off_y = old.yMin + (box_h - scale * (max(ys) - min(ys))) / 2
    pen = TTGlyphPen(None)
    for poly in POLYGONS:
        points = [(round(off_x + (x - min(xs)) * scale),
                   round(off_y + (max(ys) - y) * scale)) for x, y in poly]
        if area(points) > 0:         # TrueType outlines run clockwise
            points.reverse()
        pen.moveTo(points[0])
        for point in points[1:]:
            pen.lineTo(point)
        pen.closePath()
    new = pen.glyph()
    advance = hmtx[NEW_NAME][0]
    glyf[NEW_NAME] = new
    new.recalcBounds(glyf)
    hmtx[NEW_NAME] = (advance, new.xMin)
    out = os.path.join(out_dir, os.path.basename(path))
    font.save(out)
    return old_name, (new.xMin, new.yMin, new.xMax, new.yMax)


if __name__ == "__main__":
    out_dir = sys.argv[1]
    for font_path in sys.argv[2:]:
        print(os.path.basename(font_path), *patch(font_path, out_dir))
