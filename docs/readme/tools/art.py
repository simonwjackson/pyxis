#!/usr/bin/env python3
"""Build the README art in docs/readme/ from the player renders.

Usage (from the repository root, after docs/readme/tools/render.sh):
  docs/readme/tools/art.sh [raw-dir]

Writes, for GitHub's dark and light themes:
  masthead-dark.svg, masthead-light.svg   the opening: wordmark, promise, desktop and phone
  shape-dark.svg, shape-light.svg         how the core, plugins and players fit together
and, for both themes:
  album.png, remote.png                   rounded screens with transparent corners

Text is drawn as paths from Hanken Grotesk, so GitHub needs no font to show it.
"""
import base64
import io
import os
import sys

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw

RAW = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.environ.get("TMPDIR", "/tmp"), "pyxis-readme")
OUT = "docs/readme"
FONTS = os.environ.get("PYXIS_UI_SRC", "clients/player/ui") + "/fonts"

# The player's tokens (clients/player/ui/tokens.slint) and a light counterpart.
THEMES = {
    "dark": dict(fg="#EEE9E0", sub="#A8A298", quiet="#77726A", line="#3A3733",
                 card="#211F1D", core="#2C2A27", glow_alpha=0.20),
    "light": dict(fg="#1A1917", sub="#5F5A52", quiet="#77726A", line="#CFC8BD",
                  card="#F3F0EA", core="#E8E3DA", glow_alpha=0.28),
}
TINT = "#F2A0A8"  # the playing album's tint, from fixtures/tints.sed


class Face:
    def __init__(self, path):
        self.font = TTFont(path)
        self.glyphs = self.font.getGlyphSet()
        self.cmap = self.font.getBestCmap()
        self.upm = self.font["head"].unitsPerEm

    def width(self, text, size, tracking=0.0):
        adv = sum(self.glyphs[self.cmap[ord(ch)]].width for ch in text)
        return adv * size / self.upm + tracking * size * (len(text) - 1)

    def path(self, text, x, y, size, tracking=0.0):
        """SVG path data for text with its baseline at y."""
        s = size / self.upm
        out = []
        for ch in text:
            name = self.cmap[ord(ch)]
            pen = SVGPathPen(self.glyphs, ntos=lambda v: f"{v:.1f}".rstrip("0").rstrip("."))
            self.glyphs[name].draw(TransformPen(pen, (s, 0, 0, -s, x, y)))
            out.append(pen.getCommands())
            x += self.glyphs[name].width * s + tracking * size
        return " ".join(c for c in out if c)


REG = Face(f"{FONTS}/HankenGrotesk-Regular.ttf")
MED = Face(f"{FONTS}/HankenGrotesk-Medium.ttf")
SEMI = Face(f"{FONTS}/HankenGrotesk-SemiBold.ttf")
BOLD = Face(f"{FONTS}/HankenGrotesk-Bold.ttf")


def text(face, s, x, y, size, fill, tracking=0.0):
    return f'<path fill="{fill}" d="{face.path(s, x, y, size, tracking)}"/>'


def wrap(face, s, size, width):
    lines, line = [], ""
    for word in s.split():
        trial = f"{line} {word}".strip()
        if line and face.width(trial, size) > width:
            lines.append(line)
            line = word
        else:
            line = trial
    return lines + [line]


def jpeg_uri(path, width=None, quality=88):
    im = Image.open(path).convert("RGB")
    if width:
        im = im.resize((width, round(im.height * width / im.width)), Image.LANCZOS)
    buf = io.BytesIO()
    im.save(buf, "JPEG", quality=quality, optimize=True)
    return "data:image/jpeg;base64," + base64.b64encode(buf.getvalue()).decode()


def masthead(theme):
    t = THEMES[theme]
    W, H = 1600, 880
    desk = jpeg_uri(f"{RAW}/home-desktop.png", 1440)
    phone = jpeg_uri(f"{RAW}/now-playing-phone.png", 780)
    dx, dy, dw = 650, 40, 910
    dh = dw * 900 / 1440
    px, py, pw = 560, 250, 282
    ph = pw * 844 / 390
    lines = ["Your music,", "in one library you own."]
    promise = "".join(text(REG, l, 96, 556 + i * 46, 34, t["sub"]) for i, l in enumerate(lines))
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="Pyxis. Your music, in one library you own.">
<defs>
  <radialGradient id="glow" cx="1040" cy="500" r="380" gradientUnits="userSpaceOnUse" gradientTransform="translate(1040 500) scale(1.6 1) translate(-1040 -500)">
    <stop offset="0" stop-color="{TINT}" stop-opacity="{t["glow_alpha"]}"/>
    <stop offset="1" stop-color="{TINT}" stop-opacity="0"/>
  </radialGradient>
  <clipPath id="desk"><rect x="{dx}" y="{dy}" width="{dw}" height="{dh}" rx="14"/></clipPath>
  <clipPath id="phone"><rect x="{px}" y="{py}" width="{pw}" height="{ph}" rx="30"/></clipPath>
</defs>
<rect width="{W}" height="{H}" fill="url(#glow)"/>
<g>
  <path d="M100 332 L150 316 L204 298" stroke="{t["quiet"]}" stroke-width="1.5" fill="none"/>
  <circle cx="100" cy="332" r="4.5" fill="{t["sub"]}"/>
  <circle cx="150" cy="316" r="7.5" fill="{t["fg"]}"/>
  <circle cx="204" cy="298" r="5" fill="{t["sub"]}"/>
</g>
{text(BOLD, "Pyxis", 90, 470, 120, t["fg"], -0.03)}
{promise}
<image href="{desk}" x="{dx}" y="{dy}" width="{dw}" height="{dh}" clip-path="url(#desk)" preserveAspectRatio="xMidYMid slice"/>
<rect x="{dx}" y="{dy}" width="{dw}" height="{dh}" rx="14" fill="none" stroke="{t["line"]}"/>
<rect x="{px - 9}" y="{py - 9}" width="{pw + 18}" height="{ph + 18}" rx="38" fill="#0F0E0D" stroke="{t["line"]}"/>
<image href="{phone}" x="{px}" y="{py}" width="{pw}" height="{ph}" clip-path="url(#phone)" preserveAspectRatio="xMidYMid slice"/>
</svg>
'''


def shape(theme):
    t = THEMES[theme]
    W = 1240
    out = []

    def card(x, y, w, title, sub=None, dashed=False):
        h = 96 if sub else 68
        for face, s, size in ((MED, title, 28), (REG, sub or "", 21)):
            assert face.width(s, size) <= w - 48, f"{s!r} does not fit its card"
        stroke = f' stroke="{t["line"]}" stroke-dasharray="8 8"' if dashed else ""
        fill = "none" if dashed else t["card"]
        out.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="10" fill="{fill}"{stroke}/>')
        out.append(text(MED, title, x + 24, y + 42, 28, t["sub"] if dashed else t["fg"]))
        if sub:
            out.append(text(REG, sub, x + 24, y + 76, 21, t["quiet"] if dashed else t["sub"]))
        return y + h / 2, h

    def column(x, w, heading, rows):
        out.append(text(SEMI, heading, x, 70, 24, t["sub"]))
        y, mids = 96, []
        for title, sub in rows:
            mid, h = card(x, y, w, title, sub)
            mids.append(mid)
            y += h + 14
        return mids

    left = column(30, 340, "Where the music comes from", [
        ("YouTube Music", "plugin: search, albums, radio"),
        ("Pandora", "plugin: stations"),
        ("Soulseek", "plugin: finds better copies"),
        ("Files on your server", "imported or upgraded copies"),
    ])
    right = column(870, 340, "Where you listen", [
        ("Pyxis player", "Linux phone and desktop"),
        ("Sonos speakers", "plugin"),
        ("Your own client", "public API and browser worker"),
    ])

    cx, cy, cw = 450, 80, 340
    items = ["Library, tags and shelves", "Listening history", "Playback sessions", "Plugin settings, encrypted"]
    ch = 150 + len(items) * 56
    out.append(f'<rect x="{cx}" y="{cy}" width="{cw}" height="{ch}" rx="12" fill="{t["core"]}"/>')
    out.append(text(SEMI, "Pyxis core", cx + 28, cy + 62, 40, t["fg"]))
    out.append(text(REG, "Runs on your server.", cx + 28, cy + 100, 22, t["sub"]))
    out.append(text(REG, "Each account keeps its own:", cx + 28, cy + 128, 22, t["sub"]))
    for i, item in enumerate(items):
        y = cy + 150 + i * 56
        out.append(f'<line x1="{cx + 28}" y1="{y}" x2="{cx + cw - 28}" y2="{y}" stroke="{t["line"]}"/>')
        out.append(text(REG, item, cx + 28, y + 38, 24, t["fg"]))

    def link(x1, y1, x2, y2, dash=False):
        m = (x1 + x2) / 2
        d = ' stroke-dasharray="8 8"' if dash else ""
        out.insert(0, f'<path d="M{x1} {y1} C{m} {y1} {m} {y2} {x2} {y2}" fill="none" stroke="{t["line"]}" stroke-width="2"{d}/>')

    mid = cy + ch * 0.55
    for i, y in enumerate(left):
        link(370, y, cx, mid + (i - (len(left) - 1) / 2) * 18)
    for i, y in enumerate(right):
        link(cx + cw, mid + (i - (len(right) - 1) / 2) * 18, 870, y)

    py = cy + ch + 50
    link(cx + cw / 2, cy + ch, cx + cw / 2, py, dash=True)
    card(cx, py, cw, "Federated core", "experimental, off by default", dashed=True)
    H = py + 96 + 30
    body = "\n".join(out)
    label = ("YouTube Music, Pandora, Soulseek and files on your server feed the Pyxis core. "
             "The Pyxis player, Sonos speakers and your own clients play from it. "
             "Federation with another core is experimental and off by default.")
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="{label}">\n{body}\n</svg>\n'


def rounded(im, radius, border="#3A3733"):
    """The screen with transparent rounded corners and a hairline edge."""
    im = im.convert("RGBA")
    mask = Image.new("L", im.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, im.width - 1, im.height - 1), radius, fill=255)
    im.putalpha(mask)
    ImageDraw.Draw(im).rounded_rectangle((0, 0, im.width - 1, im.height - 1), radius, outline=border, width=2)
    return im




def photo_svg(path, width, label):
    """A photograph with rounded corners, as an SVG, so its edges sit on either theme."""
    im = Image.open(path)
    h = round(im.height * width / im.width)
    uri = jpeg_uri(path, width, quality=82)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {h}" width="{width}" height="{h}" role="img" aria-label="{label}">'
            f'<clipPath id="r"><rect width="{width}" height="{h}" rx="18"/></clipPath>'
            f'<image href="{uri}" width="{width}" height="{h}" clip-path="url(#r)"/></svg>\n')


def screens():
    album = rounded(Image.open(f"{RAW}/album-desktop.png"), 16)
    album.save(f"{OUT}/album.png", optimize=True)
    a = rounded(Image.open(f"{RAW}/now-playing-phone.png"), 28)
    b = rounded(Image.open(f"{RAW}/devices-phone.png"), 28)
    gap = 40
    pair = Image.new("RGBA", (a.width + gap + b.width, max(a.height, b.height)), (0, 0, 0, 0))
    pair.paste(a, (0, 0), a)
    pair.paste(b, (a.width + gap, 0), b)
    pair.save(f"{OUT}/remote.png", optimize=True)
    rounded(Image.open(f"{RAW}/search-desktop.png"), 16).save(f"{OUT}/search.png", optimize=True)
    with open(f"{OUT}/server.svg", "w") as f:
        f.write(photo_svg(f"{OUT}/fixtures/server.jpg", 1200, "A small home server on a bookshelf beside a row of records and a lamp."))


def main():
    for theme in THEMES:
        with open(f"{OUT}/masthead-{theme}.svg", "w") as f:
            f.write(masthead(theme))
        with open(f"{OUT}/shape-{theme}.svg", "w") as f:
            f.write(shape(theme))
    screens()
    for name in sorted(os.listdir(OUT)):
        p = f"{OUT}/{name}"
        if os.path.isfile(p):
            print(f"{os.path.getsize(p) // 1024:>6} KB  {p}")


if __name__ == "__main__":
    main()
