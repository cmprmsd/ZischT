#!/usr/bin/env python3
"""Draw every ZischT logo file from one set of geometry definitions.

Each picture is a list of filled polygons (the slant of the mark is baked
into the coordinates). The same list is written once as SVG (<polygon> or
<path fill-rule="evenodd">, solid fills, no transforms) and, where a raster
is needed, drawn with Pillow (4x supersampled). The PNG files are therefore
drawn by this script, not converted from the SVG files.

Usage:
    python3 branding/build.py                  # sources and rasters under branding/
    python3 branding/build.py --upstream DIR   # also write the files at their paths in
                                               # the Warp checkout DIR (see INSTALL)
    python3 branding/build.py --sheet FILE     # also draw a contact sheet for review

Needs Python 3 and Pillow. Writing into the checkout also needs git (a few
derived files start from the pinned upstream version, read with git show).
"""
import argparse
import io
import math
import os
import re
import subprocess
import sys

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))

# Colours of the mark (draft C, confirmed 2026-12-21).
GROUND = "#14161F"   # dark rounded square of the app icon
LIGHT = "#F2F4F8"    # the Z (and the shared top stroke) on dark grounds
ACCENT = "#FF4D8D"   # the T stem
DARK = "#14161F"     # the Z on light grounds
# Tinted icons: the terminal draws an icon's coverage in a colour chosen by
# the caller and takes the coverage from the red channel of the rendered SVG
# (crates/warpui/src/rendering/wgpu/shaders/image_shader.wgsl), so their
# fill must be white (or at least have a full red channel).
TINT = "#FFFFFF"

SLANT = math.tan(math.radians(10))  # skewX(-10deg): the top leans right


# --------------------------------------------------------------------------
# Geometry. Letters are drawn upright in a 512-unit design space (cap line
# y=136, baseline y=380, stroke 52) and slanted by skew().

STROKE = 52
CAP, BASE = 136, 380


def skew(poly):
    return [(x - SLANT * (y - BASE), y) for x, y in poly]


def rect(x0, y0, x1, y1):
    return [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]


def glyph_parts():
    """The ZT monogram: (role, polygon) with role 'z' or 't'.

    Changed from the draft for small sizes: the gap between the Z's diagonal
    and bottom stroke and the T stem is 44 units instead of 32-36, so the
    single-colour glyph still shows the T stem as its own stroke at 16 px.
    """
    s = STROKE
    stem_l, stem_r = 344, 344 + s       # T stem
    top_r = 432                          # right end of the shared top stroke
    zl, zr = 110, stem_l - 44            # Z's left edge, right edge of its lower part
    z = [
        (zl, CAP), (top_r, CAP), (top_r, CAP + s),
        (zr, CAP + s),                                   # underside of the top stroke
        (zl + 72, BASE - s),                             # diagonal, upper-right edge, down to the bottom stroke
        (zr, BASE - s), (zr, BASE), (zl, BASE), (zl, BASE - s),
        (zr - 72, CAP + s),                              # diagonal, lower-left edge, up to the top stroke
        (zl, CAP + s),
    ]
    t = rect(stem_l, CAP + s, stem_r, BASE)
    return [("z", skew(z)), ("t", skew(t))]


def word_parts():
    """'ZischT' as (role, polygon): Z and T as in the monogram, lower-case
    'isch' at x-height 172 (cap height 244) with a lighter stroke."""
    s = STROKE
    ls = 42                      # lower-case stroke
    xh = BASE - 172              # x-height line
    gap = 34
    parts = []
    # Z (its own top stroke, no crossbar)
    x = 0
    zw = 236
    parts.append(("z", skew([
        (x, CAP), (x + zw, CAP), (x + zw, CAP + s),
        (x + 80, BASE - s), (x + zw, BASE - s), (x + zw, BASE), (x, BASE), (x, BASE - s),
        (x + zw - 80, CAP + s), (x, CAP + s)])))
    x += zw + gap
    # i: stem and a square dot on the cap line
    parts.append(("z", skew(rect(x, xh, x + ls, BASE))))
    parts.append(("z", skew(rect(x, CAP, x + ls, CAP + ls))))
    x += ls + gap
    # s: three bars, upper-left and lower-right half stems
    w = 128
    mid0 = (xh + BASE) / 2 - ls / 2
    parts.append(("z", skew([
        (x, xh), (x + w, xh), (x + w, xh + ls), (x + ls, xh + ls), (x + ls, mid0),
        (x + w, mid0), (x + w, BASE), (x, BASE), (x, BASE - ls), (x + w - ls, BASE - ls),
        (x + w - ls, mid0 + ls), (x, mid0 + ls)])))
    x += w + gap
    # c: top bar, left stem, bottom bar
    w = 120
    parts.append(("z", skew([
        (x, xh), (x + w, xh), (x + w, xh + ls), (x + ls, xh + ls), (x + ls, BASE - ls),
        (x + w, BASE - ls), (x + w, BASE), (x, BASE)])))
    x += w + gap
    # h: ascender, shoulder at x-height, right stem
    w = 136
    parts.append(("z", skew([
        (x, CAP), (x + ls, CAP), (x + ls, xh), (x + w, xh), (x + w, BASE),
        (x + w - ls, BASE), (x + w - ls, xh + ls), (x + ls, xh + ls), (x + ls, BASE), (x, BASE)])))
    x += w + gap
    # T: crossbar in the light colour, stem in the accent
    tw = 236
    parts.append(("z", skew(rect(x, CAP, x + tw, CAP + s))))
    cx = x + tw / 2
    parts.append(("t", skew(rect(cx - s / 2, CAP + s, cx + s / 2, BASE))))
    return parts


def streak_parts(phase):
    """Loading frame `phase` (0..11): the glyph with three speed streaks to
    its left that run from right to left and fade in at the far end."""
    parts = [("z", p) for _, p in glyph_parts()]
    lanes = [(196, 0.0), (258, 1 / 3), (320, 2 / 3)]   # y centre, phase offset
    h = 26
    for yc, off in lanes:
        f = (phase / 12 + off) % 1.0
        length = 150 * (1 - f) + 40
        right = 96 - f * 150
        left = right - length
        left = max(left, -120)
        if right - left < 12:
            continue
        parts.append(("z", skew(rect(left, yc - h / 2, right, yc + h / 2))))
    return parts


def rounded_rect(x0, y0, x1, y1, r, n=10):
    pts = []
    for cx, cy, a0 in ((x1 - r, y0 + r, -90), (x1 - r, y1 - r, 0), (x0 + r, y1 - r, 90), (x0 + r, y0 + r, 180)):
        for i in range(n + 1):
            a = math.radians(a0 + 90 * i / n)
            pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts


def circle(cx, cy, r, n=24):
    return [(cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n)) for i in range(n)]


def drive_shape():
    """Drive: a storage drive seen from the front (one rounded outline, a
    status light and a slot), on a 24-unit grid. One evenodd path."""
    outer = rounded_rect(2, 6, 22, 18, 3.2)
    inner = rounded_rect(4, 8, 20, 16, 1.4)
    slot = rect(6, 11, 13, 13)
    light = circle(16.6, 12, 1.4, 16)
    return [outer, inner, slot, light]


def cloud_outline(n=96):
    """Outline of a cloud (three circles over a flat base), 24-unit grid,
    traced by rays from a point inside (the shape is star-shaped from it)."""
    circles = [(7.6, 13.6, 4.4), (12.6, 10.4, 6.0), (17.4, 13.8, 4.2)]
    base = (7.6, 13.6, 17.4, 18.0)   # box joining the circles' feet
    cx, cy = 12.5, 13.5
    pts = []
    for i in range(n):
        a = 2 * math.pi * i / n
        dx, dy = math.cos(a), math.sin(a)
        best = 0.0
        for (x, y, r) in circles:
            fx, fy = cx - x, cy - y
            b = fx * dx + fy * dy
            disc = b * b - (fx * fx + fy * fy - r * r)
            if disc >= 0:
                best = max(best, -b + math.sqrt(disc))
        ts = []
        x0, y0, x1, y1 = base
        if dx: ts += [(x0 - cx) / dx, (x1 - cx) / dx]
        if dy: ts += [(y0 - cy) / dy, (y1 - cy) / dy]
        for t in ts:
            if t > 0:
                px, py = cx + t * dx, cy + t * dy
                if x0 - 1e-6 <= px <= x1 + 1e-6 and y0 - 1e-6 <= py <= y1 + 1e-6:
                    best = max(best, t)
        pts.append((cx + best * dx, cy + best * dy))
    return pts


# --------------------------------------------------------------------------
# Fitting and output


def bbox(polys):
    xs = [x for p in polys for x, _ in p]
    ys = [y for p in polys for _, y in p]
    return min(xs), min(ys), max(xs), max(ys)


def fit(parts, box, align="center"):
    """Scale and move (role, polygon) parts uniformly into box=(x0,y0,x1,y1)."""
    bx0, by0, bx1, by1 = bbox([p for _, p in parts])
    x0, y0, x1, y1 = box
    k = min((x1 - x0) / (bx1 - bx0), (y1 - y0) / (by1 - by0))
    w, h = (bx1 - bx0) * k, (by1 - by0) * k
    ox = x0 + ((x1 - x0) - w) / 2 if align == "center" else x0
    oy = y0 + ((y1 - y0) - h) / 2
    return [(r, [(ox + (x - bx0) * k, oy + (y - by0) * k) for x, y in p]) for r, p in parts]


class Picture:
    """A list of layers: (fill, opacity, [polygons], evenodd)."""

    def __init__(self, w, h):
        self.w, self.h = w, h
        self.layers = []

    def add(self, fill, polys, opacity=1.0, evenodd=False):
        self.layers.append((fill, opacity, polys, evenodd))
        return self

    def svg(self):
        def num(v):
            s = f"{v:.2f}".rstrip("0").rstrip(".")
            return "0" if s == "-0" else s
        out = [f'<svg width="{num(self.w)}" height="{num(self.h)}" viewBox="0 0 {num(self.w)} {num(self.h)}" '
               f'fill="none" xmlns="http://www.w3.org/2000/svg">']
        for fill, op, polys, evenodd in self.layers:
            extra = f' fill-opacity="{op}"' if op != 1.0 else ""
            if evenodd:
                d = " ".join("M" + " L".join(f"{num(x)} {num(y)}" for x, y in p) + " Z" for p in polys)
                out.append(f'<path fill-rule="evenodd" clip-rule="evenodd" d="{d}" fill="{fill}"{extra}/>')
            else:
                for p in polys:
                    pts = " ".join(f"{num(x)},{num(y)}" for x, y in p)
                    out.append(f'<polygon points="{pts}" fill="{fill}"{extra}/>')
        out.append("</svg>")
        return "\n".join(out) + "\n"

    def png(self, pw, ph=None, ss=4):
        ph = ph or round(pw * self.h / self.w)
        kx, ky = pw * ss / self.w, ph * ss / self.h
        im = Image.new("RGBA", (pw * ss, ph * ss), (0, 0, 0, 0))
        for fill, op, polys, evenodd in self.layers:
            mask = Image.new("L", im.size, 0)
            d = ImageDraw.Draw(mask)
            if evenodd:
                for p in polys:
                    m = Image.new("L", im.size, 0)
                    ImageDraw.Draw(m).polygon([(x * kx, y * ky) for x, y in p], fill=255)
                    mask = _xor(mask, m)
            else:
                for p in polys:
                    d.polygon([(x * kx, y * ky) for x, y in p], fill=255)
            layer = Image.new("RGBA", im.size, _rgba(fill, op))
            layer.putalpha(Image.eval(mask, lambda v: int(v * op)))
            im.alpha_composite(layer)
        return im.resize((pw, ph), Image.LANCZOS)


def _xor(a, b):
    from PIL import ImageChops
    return ImageChops.logical_xor(a.convert("1"), b.convert("1")).convert("L")


def _rgba(h, op=1.0):
    h = h.lstrip("#")
    return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16), 255)


def colour_parts(pic, parts, z, t, opacity=1.0):
    pic.add(z, [p for r, p in parts if r == "z"], opacity)
    if any(r == "t" for r, _ in parts):
        pic.add(t, [p for r, p in parts if r == "t"], opacity)
    return pic


# --------------------------------------------------------------------------
# The pictures


def mark(size=512):
    """App icon: the two-colour monogram on the dark rounded square."""
    k = size / 512
    pic = Picture(size, size)
    pic.add(GROUND, [rounded_rect(16 * k, 16 * k, 496 * k, 496 * k, 112 * k, 16)])
    colour_parts(pic, fit(glyph_parts(), (100 * k, 130 * k, 412 * k, 382 * k)), LIGHT, ACCENT)
    return pic


def glyph(w=24, h=24, pad=(0.6, 3.0), fill=TINT, opacity=1.0):
    """The monogram alone in one colour, centred in a w x h icon box."""
    px, py = pad
    pic = Picture(w, h)
    return colour_parts(pic, fit(glyph_parts(), (px, py, w - px, h - py)), fill, fill, opacity)


def glyph2(w, h, box, z, t=ACCENT):
    pic = Picture(w, h)
    return colour_parts(pic, fit(glyph_parts(), box), z, t)


def wordmark(z, w=764, h=179):
    """Monogram followed by the word ZischT, centred (About page)."""
    pic = Picture(w, h)
    top, bottom = 46, 133
    g = fit(glyph_parts(), (0, top, 10000, bottom), align="left")
    gx1 = bbox([p for _, p in g])[2]
    word = fit(word_parts(), (gx1 + 40, top, 10000, bottom), align="left")
    right = bbox([p for _, p in word])[2]
    dx = (w - right) / 2
    shift = lambda parts: [(r, [(x + dx, y) for x, y in p]) for r, p in parts]
    colour_parts(pic, shift(g), z, ACCENT)
    colour_parts(pic, shift(word), z, ACCENT)
    return pic


def loading(phase, fill="#FF0505"):
    pic = Picture(30, 30)
    return colour_parts(pic, fit(streak_parts(phase), (1, 6, 29, 24)), fill, fill)


def drive(fill=TINT):
    return Picture(24, 24).add(fill, drive_shape(), evenodd=True)


def ambient(fill=TINT):
    """Cloud agents: a cloud with the monogram cut out of it."""
    pic = Picture(24, 24)
    g = [p for _, p in fit(glyph_parts(), (7.4, 11.2, 17.6, 16.6))]
    return pic.add(fill, [cloud_outline()] + g, evenodd=True)


def banner(w, h, word=True):
    """A neutral ZischT picture for marketing images that showed Warp's mark."""
    im = Image.new("RGBA", (w, h), _rgba(GROUND))
    gh = min(h * 0.34, w * 0.16)
    if word and w >= 3.2 * h:
        # wide strip: monogram and word side by side
        pic = Picture(w, h)
        total = gh * 6.4
        x0 = (w - total) / 2
        colour_parts(pic, fit(glyph_parts(), (x0, (h - gh) / 2, x0 + gh * 1.5, (h + gh) / 2)), LIGHT, ACCENT)
        colour_parts(pic, fit(word_parts(), (x0 + gh * 1.9, (h - gh) / 2, x0 + total, (h + gh) / 2), "left"), LIGHT, ACCENT)
    else:
        pic = Picture(w, h)
        gw = gh * 1.5
        colour_parts(pic, fit(glyph_parts(), ((w - gw) / 2, (h - gh) / 2 - (gh * 0.5 if word else 0),
                                              (w + gw) / 2, (h + gh) / 2 - (gh * 0.5 if word else 0))), LIGHT, ACCENT)
        if word:
            ww = gh * 3.2
            colour_parts(pic, fit(word_parts(), ((w - ww) / 2, (h + gh) / 2 + gh * 0.1,
                                                 (w + ww) / 2, (h + gh) / 2 + gh * 0.6)), LIGHT, ACCENT)
    im.alpha_composite(pic.png(w, h))
    return im


def panel_placeholder(w, h, active):
    """Stands in for the onboarding screenshots of the left panel (whose
    toolbar showed Warp's mark as the Drive button): a dark window with the
    panel, its toolbar (conversations, files, search, Drive) with the button
    of `active` highlighted, and list rows."""
    ss = 2
    im = Image.new("RGBA", (w * ss, h * ss), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    u = w * ss / 100
    fg, dim = (232, 232, 234, 255), (150, 150, 158, 255)
    lw = max(1, int(0.45 * u))
    win = (4 * u, 4 * u, 96 * u, h * ss * 0.78)
    d.rounded_rectangle(win, radius=2.5 * u, fill=(24, 24, 27, 255), outline=(60, 60, 66, 255), width=max(1, int(0.25 * u)))
    panel = (win[0], win[1] + 5 * u, win[0] + 32 * u, win[3])
    d.rectangle(panel, fill=(30, 30, 34, 255))
    d.line([(panel[2], panel[1]), (panel[2], panel[3])], fill=(60, 60, 66, 255), width=max(1, int(0.2 * u)))
    for i in range(3):  # window buttons
        d.ellipse((win[0] + (2 + 3 * i) * u, win[1] + 1.6 * u, win[0] + (4 + 3 * i) * u, win[1] + 3.6 * u), fill=(70, 70, 76, 255))
    by = panel[1] + 2 * u
    for i, name in enumerate(("conversations", "files", "search", "drive")):
        bx = panel[0] + (2 + 7 * i) * u
        c = fg if name == active else dim
        if name == active:
            d.rounded_rectangle((bx, by, bx + 6 * u, by + 6 * u), radius=1 * u, fill=(58, 58, 64, 255))
        cx, cy = bx + 3 * u, by + 3 * u
        if name == "conversations":   # clock
            d.ellipse((cx - 1.9 * u, cy - 1.9 * u, cx + 1.9 * u, cy + 1.9 * u), outline=c, width=lw)
            d.line([(cx, cy - 1.1 * u), (cx, cy), (cx + 0.9 * u, cy + 0.6 * u)], fill=c, width=lw)
        elif name == "files":         # page with a folded corner
            x0, y0, x1, y1 = cx - 1.5 * u, cy - 2 * u, cx + 1.5 * u, cy + 2 * u
            d.line([(x0, y0), (x1 - 1 * u, y0), (x1, y0 + 1 * u), (x1, y1), (x0, y1), (x0, y0)], fill=c, width=lw, joint="curve")
        elif name == "search":        # magnifier
            d.ellipse((cx - 1.9 * u, cy - 1.9 * u, cx + 0.9 * u, cy + 0.9 * u), outline=c, width=lw)
            d.line([(cx + 0.6 * u, cy + 0.6 * u), (cx + 2 * u, cy + 2 * u)], fill=c, width=lw)
        else:
            im.alpha_composite(drive("#%02X%02X%02X" % c[:3]).png(int(5 * u)), (int(bx + 0.5 * u), int(by + 0.5 * u)))
    y = by + 10 * u
    for i, ww in enumerate((18, 14, 20, 12, 16, 15, 19, 11, 17, 13)):
        d.rounded_rectangle((panel[0] + (3 if i % 3 else 2) * u, y, panel[0] + (3 + ww) * u, y + 1.4 * u), radius=0.7 * u, fill=(80, 80, 88, 255))
        y += 4 * u
        if y > panel[3] - 4 * u:
            break
    return im.resize((w, h), Image.LANCZOS)


# --------------------------------------------------------------------------
# Files

SIZES = (16, 24, 32, 48, 64, 128, 256, 512)
SVG = "app/assets/bundled/svg/"
PNG = "app/assets/async/png/"
PIN_FILE = os.path.join(HERE, "..", "upstream.lock")

# Upstream SVGs whose only Warp element is a small mark drawn on merchandise
# (referral page): the mark's <path> is dropped, the rest is kept as is.
# file -> index of the <path> element that is the mark (in the pinned file).
REFERRAL_MARK_PATH = {
    "referral-backpack.svg": 1,
    "referral-hydroflask.svg": 4,
    "referral-keycaps.svg": 0,
    "referral-notebook.svg": 1,
    "referral-tshirt.svg": 1,
}


def sources():
    """Files under branding/ (sources and rasters)."""
    files = {
        "mark.svg": mark().svg(),
        "glyph.svg": glyph().svg(),
        "wordmark-light.svg": wordmark(LIGHT).svg(),
        "wordmark-dark.svg": wordmark(DARK).svg(),
        "drive.svg": drive().svg(),
    }
    for i in range(12):
        files[f"loading/{i}.svg"] = loading(i, TINT).svg()
    return files


def upstream_files(pin_reader):
    """path in the checkout -> bytes."""
    f = {}
    def put_svg(path, pic):
        f[path] = pic.svg().encode()
    # Tinted icons (drawn in the caller's colour).
    put_svg(SVG + "warp-drive.svg", glyph())                       # Icon::Agent, Icon::Warp, Drive search filter
    put_svg(SVG + "warp-3.svg", glyph())                           # Icon::Oz, slash commands
    put_svg(SVG + "warp-2.svg", glyph(16, 12, (0.8, 1.2)))         # a slash command (16x12 box)
    put_svg(SVG + "warp.svg", drive())                             # Icon::WarpDrive (Drive panel)
    put_svg(SVG + "warp-logo-neutral.svg", glyph(38, 30, (0.7, 1.0), "#FAF9F6", 0.15))  # get-started watermark
    put_svg(SVG + "ambient-agent-mode.svg", ambient())             # Icon::AmbientAgentMode
    for i in range(12):
        put_svg(SVG + f"warp-loading-{i}.svg", loading(i))          # Icon::Warping0..11
    # Drawn in their own colours (Image), and warp-logo-light also tinted (Icon::WarpLogoLight).
    put_svg(SVG + "warp-logo-light.svg", glyph2(253, 200, (35, 25.5, 218, 170.5), LIGHT))
    put_svg(SVG + "warp-logo-dark.svg", glyph2(253, 200, (35, 25.5, 218, 170.5), DARK))
    put_svg(SVG + "warp-logo-with-light-title.svg", wordmark(LIGHT))
    put_svg(SVG + "warp-logo-with-dark-title.svg", wordmark(DARK))
    # Merchandise icons on the referral page: drop the mark.
    for name, idx in REFERRAL_MARK_PATH.items():
        src = pin_reader(SVG + name).decode()
        paths = list(re.finditer(r"<path\b[^>]*/>\n?", src))
        m = paths[idx]
        f[SVG + name] = (src[:m.start()] + src[m.end():]).encode()

    def put_png(path, im, **kw):
        b = io.BytesIO()
        im.save(b, "PNG", optimize=True, **kw)
        f[path] = b.getvalue()
    # App icon and its Windows form, the macOS channel icons.
    put_png("app/channels/oss/icon/no-padding/512x512.png", mark().png(512))
    b = io.BytesIO()
    mark().png(256).save(b, "ICO", sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (256, 256)],
                         append_images=[mark().png(s) for s in (16, 32, 48, 64)])
    f["app/channels/oss/icon/no-padding/icon.ico"] = b.getvalue()
    big = Image.new("RGBA", (1024, 1024), (0, 0, 0, 0))
    big.alpha_composite(mark(824).png(824), (100, 100))
    for name in ("local", "dev", "blue"):
        put_png(f"app/assets/bundled/png/{name}.png", big)
    # Marketing pictures that showed Warp's mark: a neutral picture, same size.
    for path, (w, h) in {
        PNG + "onboarding/openwarp_launch_banner.png": (420, 92),
        PNG + "onboarding/agent_cli_launch_banner.png": (720, 880),
        PNG + "concurrency_limit_header.png": (800, 184),
        PNG + "Trial-Image.png": (1086, 710),
        PNG + "agents_3_first_party_integration.png": (1086, 710),
    }.items():
        put_png(path, banner(w, h))
    # Onboarding screenshots of the left panel: its toolbar showed the mark
    # (as the Drive button). Same size, a drawn stand-in.
    for name, active in (("customize_warpdrive", "drive"), ("customize_fileexplorer", "files"),
                         ("customize_filesearch", "search"), ("customize_conversation", "conversations")):
        for folder, prefix in (("agent_intention", ""), ("terminal_intention", "terminal_")):
            for form in ("horizontal", "vertical"):
                path = PNG + f"onboarding/{folder}/{prefix}{name}_{form}.png"
                try:
                    data = pin_reader(path)
                except subprocess.CalledProcessError:
                    continue   # no such variant (no terminal_customize_conversation_*)
                w, h = Image.open(io.BytesIO(data)).size
                put_png(path, panel_placeholder(w, h, active))
    return f


def sheet(path):
    """Review sheet: the mark at every size, the glyph both ways round at
    16/24/48, both wordmarks, the 12 loading frames, Drive and cloud icons."""
    W = 1500
    im = Image.new("RGBA", (W, 1500), (128, 128, 132, 255))
    d = ImageDraw.Draw(im)
    x = 20
    for s in (512, 256, 128, 64, 48, 32, 24, 16):
        im.alpha_composite(mark().png(s), (x, 20 + 512 - s))
        x += s + 16
    y = 560
    for bg, fg in (((20, 22, 31, 255), "#FFFFFF"), ((255, 255, 255, 255), DARK)):
        d.rectangle((20, y, 700, y + 120), fill=bg)
        x = 40
        for s in (16, 24, 48):
            for pic in (glyph(fill=fg), drive(fg), ambient(fg)):
                im.alpha_composite(pic.png(s), (x, y + 60 - s // 2))
                x += s + 20
            x += 20
        # 2x enlargement of the 16 and 24 px glyph (nearest neighbour)
        for s in (16, 24):
            g = glyph(fill=fg).png(s).resize((s * 4, s * 4), Image.NEAREST)
            im.alpha_composite(g, (x, y + 60 - s * 2))
            x += s * 4 + 20
        y += 140
    d.rectangle((720, 560, 1480, 840), fill=(20, 22, 31, 255))
    im.alpha_composite(wordmark(LIGHT).png(382), (740, 570))
    d.rectangle((720, 700, 1480, 840), fill=(255, 255, 255, 255))
    im.alpha_composite(wordmark(DARK).png(382), (740, 710))
    im.alpha_composite(wordmark(LIGHT).png(191), (1160, 600))
    y = 870
    d.rectangle((20, y, 1480, y + 110), fill=(20, 22, 31, 255))
    for i in range(12):
        im.alpha_composite(loading(i, "#FFFFFF").png(90), (30 + i * 120, y + 10))
    y = 1000
    d.rectangle((20, y, 1480, y + 70), fill=(20, 22, 31, 255))
    for i in range(12):
        im.alpha_composite(loading(i, "#FFFFFF").png(30), (30 + i * 120, y + 20))
    im.alpha_composite(banner(420, 92), (20, 1090))
    im.alpha_composite(banner(800, 184).resize((400, 92)), (460, 1090))
    im.alpha_composite(banner(720, 880).resize((180, 220)), (880, 1090))
    for i, act in enumerate(("conversations", "files", "search", "drive")):
        im.alpha_composite(panel_placeholder(1803, 2040, act).resize((100, 113)), (1080 + (i % 2) * 105, 1090 + (i // 2) * 118))
    im.alpha_composite(glyph2(253, 200, (35, 25.5, 218, 170.5), LIGHT).png(126), (20, 1200))
    d.rectangle((160, 1200, 290, 1300), fill=(255, 255, 255, 255))
    im.alpha_composite(glyph2(253, 200, (35, 25.5, 218, 170.5), DARK).png(126), (160, 1200))
    im.convert("RGB").save(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--upstream", help="Warp checkout to write the logo files into")
    ap.add_argument("--sheet", help="write a review sheet PNG here")
    a = ap.parse_args()

    for rel, text in sources().items():
        p = os.path.join(HERE, rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w") as fh:
            fh.write(text)
    os.makedirs(os.path.join(HERE, "out"), exist_ok=True)
    for s in SIZES:
        mark().png(s).save(os.path.join(HERE, "out", f"zischt-{s}.png"), optimize=True)

    if a.upstream:
        pin = open(PIN_FILE).read().strip()

        def pin_reader(path):
            return subprocess.run(["git", "-C", a.upstream, "show", f"{pin}:{path}"],
                                  check=True, capture_output=True).stdout
        for rel, data in upstream_files(pin_reader).items():
            with open(os.path.join(a.upstream, rel), "wb") as fh:
                fh.write(data)
    if a.sheet:
        sheet(a.sheet)


if __name__ == "__main__":
    sys.exit(main())
