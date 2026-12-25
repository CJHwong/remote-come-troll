#!/usr/bin/env python3
"""Build the terminal's extra characters: lines, blocks, signs and prompt icons.

usage: uv run --with fonttools --with brotli python scripts/terminal-fonts.py SOURCES OUT

SOURCES holds these files:
  JetBrainsMono-Regular.ttf        github.com/JetBrains/JetBrainsMono (OFL)
  NotoSansSymbols2-Regular.ttf     github.com/google/fonts (OFL)
  NotoSansMath-Regular.ttf         github.com/google/fonts (OFL)
  SymbolsNerdFontMono-Regular.ttf  github.com/ryanoasis/nerd-fonts (see its README)

A terminal is a grid, so each character here is exactly as wide as a letter of the
terminal typeface. Blocks fill the whole cell, so pictures made of them have no gaps.
"""

import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.misc.transform import Transform
from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

# The cell of JetBrains Mono: 600 wide, from -300 to 1020, in 1000 units.
WIDE, LOW, HIGH = 600, -300, 1020
TALL, MIDDLE = HIGH - LOW, (HIGH + LOW) / 2
# Neighbours overlap a little, so a cell at a broken pixel shows no line between them.
LAP = 24

ICONS = {
    "powerline": [(0xE0A0, 0xE0D7)],
    "weather": [(0xE200, 0xE3FF)],
    "files": [(0xE5FA, 0xE6FF)],
    "languages": [(0xE700, 0xE8FF), (0xE900, 0xE9FF)],
    "editor": [(0xEA60, 0xEC1E)],
    "awesome": [(0xED00, 0xF2FF)],
    "logos": [(0xF300, 0xF3FF)],
    "octicons": [(0xF400, 0xF533)],
    "material": [(0xF0000, 0xF1FFF)],
}


def rectangle(pen, left, bottom, right, top):
    pen.moveTo((left, bottom))
    pen.lineTo((left, top))
    pen.lineTo((right, top))
    pen.lineTo((right, bottom))
    pen.closePath()


def part(pen, left, top, right, bottom):
    """Fills a part of the cell, given in shares of it from the top left."""
    rectangle(
        pen,
        round(left * WIDE) - (LAP if left == 0 else 0),
        round(HIGH - bottom * TALL) - (LAP if bottom == 1 else 0),
        round(right * WIDE) + (LAP if right == 1 else 0),
        round(HIGH - top * TALL) + (LAP if top == 0 else 0),
    )


def drawn(parts):
    pen = TTGlyphPen(None)
    for box in parts:
        part(pen, *box)
    return pen.glyph()


def blocks():
    """The block elements, without the three shades, which are patterns."""
    yield 0x2580, [(0, 0, 1, 0.5)]
    for step in range(1, 9):
        yield 0x2580 + step, [(0, 1 - step / 8, 1, 1)]
    for step in range(1, 8):
        yield 0x2588 + step, [(0, 0, 1 - step / 8, 1)]
    yield 0x2590, [(0.5, 0, 1, 1)]
    yield 0x2594, [(0, 0, 1, 1 / 8)]
    yield 0x2595, [(7 / 8, 0, 1, 1)]
    corners = {
        "a": (0, 0, 0.5, 0.5),
        "b": (0.5, 0, 1, 0.5),
        "c": (0, 0.5, 0.5, 1),
        "d": (0.5, 0.5, 1, 1),
    }
    for code, names in enumerate(
        ["c", "d", "a", "acd", "ad", "abc", "abd", "b", "bc", "bcd"], 0x2596
    ):
        yield code, [corners[name] for name in names]


def mosaics():
    """Six parts in two columns and three rows. Four patterns are older blocks."""
    code = 0x1FB00
    for bits in range(1, 63):
        if bits in (0b010101, 0b101010):
            continue
        yield (
            code,
            [
                (
                    place % 2 / 2,
                    place // 2 / 3,
                    place % 2 / 2 + 0.5,
                    (place // 2 + 1) / 3,
                )
                for place in range(6)
                if bits >> place & 1
            ],
        )
        code += 1


def braille():
    places = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]
    for bits in range(256):
        pen = TTGlyphPen(None)
        for bit, (column, row) in enumerate(places):
            if bits >> bit & 1:
                left, top = 100 + column * 300, HIGH - 115 - row * 330
                rectangle(pen, left, top - 100, left + 100, top)
        yield 0x2800 + bits, pen.glyph()


def corner_line():
    """The sign before the result of a command."""
    pen = TTGlyphPen(None)
    rectangle(pen, 250, 330, 330, HIGH)
    rectangle(pen, 250, 330, WIDE - 40, 410)
    return pen.glyph()


def copied(font, name, move):
    glyphs = font.getGlyphSet()
    whole = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(whole)
    pen = TTGlyphPen(None)
    whole.replay(TransformPen(pen, move))
    return pen.glyph()


def bounds(font, name):
    pen = BoundsPen(font.getGlyphSet())
    font.getGlyphSet()[name].draw(pen)
    return pen.bounds


def fitted(font, name):
    """A sign from a typeface with wider letters, made as large as one cell allows."""
    box = bounds(font, name)
    if not box:
        return TTGlyphPen(None).glyph()
    scale = min(
        560 / (box[2] - box[0]),
        760 / (box[3] - box[1]),
        1.15 * 1000 / font["head"].unitsPerEm,
    )
    across, up = (box[0] + box[2]) / 2, (box[1] + box[3]) / 2
    return copied(
        font,
        name,
        Transform(scale, 0, 0, scale, WIDE / 2 - across * scale, MIDDLE - up * scale),
    )


def filled(font, name):
    """A separator that must touch the cells beside it."""
    left, bottom, right, top = bounds(font, name)
    across, up = (WIDE + 2 * LAP) / (right - left), (TALL + 2 * LAP) / (top - bottom)
    return copied(
        font,
        name,
        Transform(across, 0, 0, up, -LAP - left * across, LOW - LAP - bottom * up),
    )


def save(path, family, glyphs):
    names = {code: f"u{code:X}" for code in sorted(glyphs)}
    builder = FontBuilder(1000, isTTF=True)
    builder.setupGlyphOrder([".notdef", *names.values()])
    builder.setupCharacterMap(names)
    builder.setupGlyf(
        {
            ".notdef": TTGlyphPen(None).glyph(),
            **{names[code]: glyph for code, glyph in glyphs.items()},
        }
    )
    table = builder.font["glyf"]
    builder.setupHorizontalMetrics(
        {
            name: (WIDE, getattr(table[name], "xMin", 0) or 0)
            for name in builder.font.getGlyphOrder()
        }
    )
    builder.setupHorizontalHeader(ascent=HIGH, descent=LOW)
    builder.setupNameTable({"familyName": family, "styleName": "Regular"})
    builder.setupOS2(
        sTypoAscender=HIGH, sTypoDescender=LOW, usWinAscent=HIGH, usWinDescent=-LOW
    )
    builder.setupPost(keepGlyphNames=False)
    builder.font.flavor = "woff2"
    builder.font["head"].created = builder.font["head"].modified = 3849984000
    builder.save(path)
    print(f"{path.name}: {len(glyphs)} characters, {path.stat().st_size // 1024} KB")


def signs(mono, others):
    """Symbols that a terminal program shows. The first source that has one gives it."""
    found = {}
    known = mono.getBestCmap()
    for code in [*range(0x2000, 0x2C00), *range(0x1F780, 0x1F800)]:
        if code in known:
            found[code] = copied(mono, known[code], Transform())
            continue
        for font in others:
            if code in font.getBestCmap() and not 0x2800 <= code < 0x2900:
                found[code] = fitted(font, font.getBestCmap()[code])
                break
    # Spaces and marks without a picture keep the behaviour of the browser.
    for code in [
        *range(0x2000, 0x2010),
        *range(0x2028, 0x2030),
        *range(0x205F, 0x2070),
    ]:
        found.pop(code, None)
    found.update({code: drawn(parts) for code, parts in [*blocks(), *mosaics()]})
    found.update(braille())
    found[0x23BF] = corner_line()
    return found


def touches(code):
    """Powerline separators meet the cells beside them."""
    return 0xE0B0 <= code <= 0xE0D4


def main(sources, out):
    def load(name):
        return TTFont(sources / name)

    mono, icons = (
        load("JetBrainsMono-Regular.ttf"),
        load("SymbolsNerdFontMono-Regular.ttf"),
    )
    others = [load("NotoSansSymbols2-Regular.ttf"), load("NotoSansMath-Regular.ttf")]
    save(out / "terminal-signs.woff2", "Terminal Signs", signs(mono, others))
    known = icons.getBestCmap()
    for family, ranges in ICONS.items():
        codes = [
            code
            for first, last in ranges
            for code in range(first, last + 1)
            if code in known
        ]
        save(
            out / f"terminal-{family}.woff2",
            f"Terminal {family}",
            {
                code: (filled if touches(code) else fitted)(icons, known[code])
                for code in codes
            },
        )


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(Path(sys.argv[1]), Path(sys.argv[2]))
