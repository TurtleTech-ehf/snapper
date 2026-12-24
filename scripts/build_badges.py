#!/usr/bin/env python3
"""Write the words of the badges as outlines.

A badge is an image on other people's pages. The fonts there differ, and a
wide one pushed the last word out of the badge. Outlines look the same
everywhere. Usage, after web/fetch-fonts.sh has run:

    python3 scripts/build_badges.py web/.font-cache site-svelte/static
"""

import re
import sys
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

BADGES = {
    "antics": ("Stats by ", "Antics", "#ffb6a4"),
    "ookcite": ("Cite with ", "OokCite", "#ffd069"),
    "ridley": ("Papers in ", "Ridley", "#a8dcff"),
    "snapper": ("Read with ", "Snapper", "#ffe490"),
}
SIZE = 14
LEFT, RIGHT, BASELINE = 46, 158, 23


def advance(font, text):
    cmap, metrics = font.getBestCmap(), font["hmtx"]
    return sum(metrics[cmap[ord(char)]][0] for char in text) / font["head"].unitsPerEm


def outline(font, text, x, size):
    glyphs, cmap = font.getGlyphSet(), font.getBestCmap()
    scale = size / font["head"].unitsPerEm
    pen = SVGPathPen(glyphs, ntos=lambda value: f"{value:.1f}".rstrip("0").rstrip("."))
    for char in text:
        name = cmap[ord(char)]
        glyphs[name].draw(TransformPen(pen, (scale, 0, 0, -scale, x, BASELINE)))
        x += glyphs[name].width * scale
    return pen.getCommands(), x


def main():
    fonts, static = Path(sys.argv[1]), Path(sys.argv[2])
    regular, bold = TTFont(fonts / "atkinson-regular"), TTFont(fonts / "atkinson-bold")
    for name, (words, service, color) in BADGES.items():
        width = advance(regular, words) + advance(bold, service)
        size = min(SIZE, (RIGHT - LEFT) / width)
        x = LEFT + (RIGHT - LEFT - width * size) / 2
        first, x = outline(regular, words, x, size)
        second, _ = outline(bold, service, x, size)
        label = f'<g class="label"><path fill="#fffdf3" d="{first}"/><path fill="{color}" d="{second}"/></g>'
        path = static / f"{name}-badge.svg"
        svg, count = re.subn(
            r'<text .*?</text>|<g class="label">.*?</g>', lambda _: label, path.read_text(encoding="utf-8"), flags=re.S
        )
        if count != 1:
            raise SystemExit(f"{path} has {count} labels")
        path.write_text(svg, encoding="utf-8")


if __name__ == "__main__":
    main()
