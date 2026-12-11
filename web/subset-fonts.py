#!/usr/bin/env python3
"""Subset the pinned font files to the woff2 faces the page uses.

Latin and latin-ext cover the ranges Google Fonts publishes for these
families. Weights are the ones app.css sets: 400, 500, 600, 700, and 800
for Atkinson Hyperlegible Next, and 400 for JetBrains Mono.
"""

import io
import sys
import zipfile
from pathlib import Path

from fontTools.subset import Options, Subsetter, parse_unicodes
from fontTools.ttLib import TTFont

LATIN = (
    "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,"
    "U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,"
    "U+2212,U+2215,U+FEFF,U+FFFD"
)
LATIN_EXT = (
    "U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,"
    "U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,"
    "U+20A0-20AB,U+20AD-20C4,U+2113,U+2C60-2C7F,U+A720-A7FF"
)
UNICODES = parse_unicodes(LATIN + "," + LATIN_EXT)
FEATURES = ["kern", "calt", "ccmp", "locl", "mark", "mkmk"]
EACH_LIMIT = 200 * 1024
TOTAL_LIMIT = 150 * 1024

ATKINSON = (
    ("atkinson-regular", "atkinson-hyperlegible-next-400.woff2"),
    ("atkinson-medium", "atkinson-hyperlegible-next-500.woff2"),
    ("atkinson-semibold", "atkinson-hyperlegible-next-600.woff2"),
    ("atkinson-bold", "atkinson-hyperlegible-next-700.woff2"),
    ("atkinson-extrabold", "atkinson-hyperlegible-next-800.woff2"),
)


def subset(src, dest):
    font = TTFont(src)
    created = font["head"].created
    modified = font["head"].modified
    options = Options()
    options.flavor = "woff2"
    options.layout_features = FEATURES
    options.hinting = True
    options.name_IDs = ["*"]
    options.name_legacy = True
    options.name_languages = ["*"]
    options.notdef_glyph = True
    options.notdef_outline = True
    options.recommended_glyphs = True
    options.legacy_cmap = True
    options.symbol_cmap = True
    options.glyph_names = True
    options.desubroutinize = True
    options.recalc_timestamp = False
    subsetter = Subsetter(options=options)
    subsetter.populate(unicodes=UNICODES)
    subsetter.subset(font)
    # Keep the upstream timestamps. save() otherwise stamps the current time.
    font.recalcTimestamp = False
    font["head"].created = created
    font["head"].modified = modified
    ttf_buf = io.BytesIO()
    font.save(ttf_buf)
    packed = TTFont(io.BytesIO(ttf_buf.getvalue()), recalcTimestamp=False)
    buf = io.BytesIO()
    packed.flavor = "woff2"
    packed.save(buf)
    data = buf.getvalue()
    if data[:4] != b"wOF2":
        raise SystemExit(f"{dest.name} is not woff2")
    if len(data) > EACH_LIMIT:
        raise SystemExit(f"{dest.name} is {len(data)} bytes")
    dest.write_bytes(data)
    return len(data)


def main():
    cache = Path(sys.argv[1])
    out = Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    total = 0
    for src_name, dest_name in ATKINSON:
        size = subset(cache / src_name, out / dest_name)
        total += size
        print(f"{size} {dest_name}")
    with zipfile.ZipFile(cache / "jetbrains-zip") as archive:
        regular = archive.read("fonts/ttf/JetBrainsMono-Regular.ttf")
        license_text = archive.read("OFL.txt")
    regular_path = cache / "jetbrains-regular.ttf"
    regular_path.write_bytes(regular)
    size = subset(regular_path, out / "jetbrains-mono-400.woff2")
    total += size
    print(f"{size} jetbrains-mono-400.woff2")
    if total > TOTAL_LIMIT:
        raise SystemExit(f"font bytes {total} exceed {TOTAL_LIMIT}")
    (out / "AtkinsonHyperlegibleNext-OFL.txt").write_bytes((cache / "atkinson-ofl").read_bytes())
    (out / "JetBrainsMono-OFL.txt").write_bytes(license_text)
    print(f"font bytes {total}")


if __name__ == "__main__":
    main()
