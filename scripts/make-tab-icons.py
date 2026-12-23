#!/usr/bin/env python3
"""Draws the signs of the five pages for Linux: crates/app/assets/fonts/TabIcons.ttf (needs fontTools).

Windows has such signs in a font of its own that may not be shipped. These are drawn here, at the same code points.
Every line is a chain of round-ended pieces that overlap; a font fills them as one shape.
"""
from math import atan2, cos, hypot, pi, sin
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

EM, MIDDLE, LINE = 1000, 235, 58  # MIDDLE: how high the middle of a sign stands, to be level with the words beside it


def arc(x, y, r, start, end, steps=20):
    return [(x + r * cos(start + (end - start) * i / steps), y + r * sin(start + (end - start) * i / steps)) for i in range(steps + 1)]


def box(left, bottom, right, top, r):
    corners = [(right - r, top - r, 0), (left + r, top - r, pi / 2), (left + r, bottom + r, pi), (right - r, bottom + r, 3 * pi / 2)]
    path = [p for x, y, a in corners for p in arc(x, y, r, a, a + pi / 2, 5)]
    return path + path[:1]


def moon():
    # A circle, and the bite another one takes out of it.
    x, y, r, bx, by = 30, -30, 400, -215, 215
    toward, half = atan2(by - y, bx - x), pi / 3.35
    outside = arc(x, y, r, toward + half, toward + 2 * pi - half, 40)
    (ax, ay), (cx, cy) = outside[-1], outside[0]
    start, end = atan2(ay - by, ax - bx), atan2(cy - by, cx - bx)
    if start - end > pi:
        end += 2 * pi
    elif end - start > pi:
        start += 2 * pi
    return [outside + arc(bx, by, hypot(ax - bx, ay - by), start, end, 20)[1:]]


def people():
    head = arc(-140, 245, 155, 0, 2 * pi, 32)
    body = arc(-355, -55, 45, pi, pi / 2, 4) + arc(75, -55, 45, pi / 2, 0, 4) + arc(-140, -140, 260, 0, -pi, 24) + [(-400, -55)]
    head_behind = arc(255, 195, 105, 0, 2 * pi, 24)
    body_behind = [(240, -10)] + arc(365, -55, 45, pi / 2, 0, 4) + arc(230, -140, 180, 0, -pi / 2, 12)
    return [head, body, head_behind, body_behind]


def server():
    return [box(-180, -120, 180, 420, 60), [(-75, 290), (75, 290)], [(-75, 175), (75, 175)], [(0, -120), (0, -250)], box(-110, -400, 110, -250, 45), [(-420, -325), (-110, -325)], [(110, -325), (420, -325)]]


def activity():
    return [box(-400, -400, 400, 400, 110), [(-255, -20), (-150, -20), (-55, 205), (60, -205), (140, -20), (255, -20)]]


def gear():
    path = []
    for i in range(6):
        a = pi * i / 3 + pi / 2
        path += [(r * cos(a + by), r * sin(a + by)) for r, by in ((300, -0.33), (415, -0.2), (415, 0.2), (300, 0.33))]
    return [path + path[:1], arc(0, 0, 135, 0, 2 * pi, 28)]


def draw(lines):
    pen = TTGlyphPen(None)
    def shape(points):
        area = sum(x1 * y2 - x2 * y1 for (x1, y1), (x2, y2) in zip(points, points[1:] + points[:1]))
        points = [(round(x + EM / 2), round(y + MIDDLE)) for x, y in (points if area < 0 else points[::-1])]  # all the same way round
        pen.moveTo(points[0])
        for p in points[1:]:
            pen.lineTo(p)
        pen.closePath()
    for line in lines:
        for (x1, y1), (x2, y2) in zip(line, line[1:]):
            if hypot(x2 - x1, y2 - y1) > 0.5:
                a = atan2(y2 - y1, x2 - x1)
                shape(arc(x2, y2, LINE / 2, a - pi / 2, a + pi / 2, 6) + arc(x1, y1, LINE / 2, a + pi / 2, a + 3 * pi / 2, 6))
    return pen.glyph()


SIGNS = {0xE708: ("home", moon), 0xE716: ("agents", people), 0xE968: ("servers", server), 0xE9D9: ("resources", activity), 0xE713: ("settings", gear)}

if __name__ == "__main__":
    names = [".notdef"] + [n for n, _ in SIGNS.values()]
    font = FontBuilder(EM, isTTF=True)
    font.setupGlyphOrder(names)
    font.setupCharacterMap({code: n for code, (n, _) in SIGNS.items()})
    font.setupGlyf({".notdef": TTGlyphPen(None).glyph()} | {n: draw(f()) for n, f in SIGNS.values()})
    glyf = font.font["glyf"]
    font.setupHorizontalMetrics({n: (EM, getattr(glyf[n], "xMin", 0)) for n in names})
    font.setupHorizontalHeader(ascent=1069, descent=-293)
    font.setupNameTable({"familyName": "Nocturnal Agents tab icons", "styleName": "Regular"})
    font.setupOS2(sTypoAscender=1069, sTypoDescender=-293, usWinAscent=1069, usWinDescent=293)
    font.setupPost(keepGlyphNames=False)
    font.font["head"].created = font.font["head"].modified = 0  # the same file every time
    font.font.recalcTimestamp = False
    out = Path(__file__).parent.parent / "crates/app/assets/fonts/TabIcons.ttf"
    font.save(out)
    print(out, out.stat().st_size, "bytes")
