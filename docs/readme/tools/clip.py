#!/usr/bin/env python3
"""Compose remote.gif from two player renders, as a function of time.

Usage: clip.py <render-dir> <out.gif>   (docs/readme/tools/clip.sh runs it; needs ffmpeg and gifsicle)
<render-dir> holds before.png and after.png (the Devices screen at scale 2).

Motion spec (loop 5000 ms, 20 fps):

| Element              | Kind         | Start | Duration | Change                        | Easing                 |
|----------------------|--------------|-------|----------|-------------------------------|------------------------|
| Before               | hold         | 0     | 1300     | the phone plays here          | -                      |
| Tap mark             | focus travel | 1300  | 200      | scale 0.6 -> 1, opacity 0 -> .38 | cubic-bezier(.2,0,0,1) |
| Screen               | structural   | 1600  | 0        | cut to after, as the app does | -                      |
| Tap mark             | focus travel | 1600  | 200      | opacity .38 -> 0              | cubic-bezier(0,0,.2,1) |
| After                | hold         | 1600  | 2800     | Living Room plays, controlled | -                      |
| Loop seam            | idle         | 4400  | 400      | fade back to before           | cubic-bezier(.4,0,.2,1)|
| Before               | hold         | 4800  | 200      | frame at 5000 = frame at 0    | -                      |
"""
import os
import subprocess
import sys
import tempfile

from PIL import Image, ImageDraw

LOOP_MS, FPS = 5000, 20
TAP_AT, RELEASE_AT, SEAM_AT, SEAM_MS = 1300, 1600, 4400, 400
# Centre of "Play phone's music here" on the idle Living Room card, at scale 2.
TAP = (292, 824)
MARK_D = 96
GRAPHITE = (26, 25, 23)
BONE = (238, 233, 224)


def bezier(p1x, p1y, p2x, p2y):
    """A CSS cubic-bezier easing as a function of progress 0..1."""
    def at(t, a, b):
        return 3 * a * t * (1 - t) ** 2 + 3 * b * t * t * (1 - t) + t ** 3

    def ease(x):
        lo, hi = 0.0, 1.0
        for _ in range(40):
            mid = (lo + hi) / 2
            if at(mid, p1x, p2x) < x:
                lo = mid
            else:
                hi = mid
        return at((lo + hi) / 2, p1y, p2y)
    return ease


STANDARD = bezier(0.2, 0, 0, 1)
EASE_OUT = bezier(0, 0, 0.2, 1)
SEAM = bezier(0.4, 0, 0.2, 1)


def progress(t, start, dur):
    return min(1.0, max(0.0, (t - start) / dur))


def mark(frame, scale, opacity):
    if opacity <= 0:
        return frame
    layer = Image.new("RGBA", frame.size, (0, 0, 0, 0))
    r = MARK_D * scale / 2
    # A graphite disc with a bone ring reads on the bone button and on the dark card.
    ImageDraw.Draw(layer).ellipse((TAP[0] - r, TAP[1] - r, TAP[0] + r, TAP[1] + r),
                                  fill=GRAPHITE + (round(255 * opacity),),
                                  outline=BONE + (round(255 * min(1.0, opacity * 2.4)),), width=5)
    return Image.alpha_composite(frame, layer)


def render(t, before, after):
    """The frame at t milliseconds. Pure: the same t gives the same frame."""
    t = t % LOOP_MS
    if t < RELEASE_AT:
        frame = before.copy()
        if t >= TAP_AT:
            p = STANDARD(progress(t, TAP_AT, 200))
            frame = mark(frame, 0.6 + 0.4 * p, 0.38 * p)
        return frame
    frame = after.copy()
    fade = EASE_OUT(progress(t, RELEASE_AT, 200))
    frame = mark(frame, 1.0, 0.38 * (1 - fade))
    if t >= SEAM_AT:
        frame = Image.blend(frame, before, SEAM(progress(t, SEAM_AT, SEAM_MS)))
    return frame



def rounded(frame, radius=56, border=(58, 55, 51)):
    """Transparent rounded corners and a hairline edge, like the README stills."""
    mask = Image.new("L", frame.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, frame.width - 1, frame.height - 1), radius, fill=255)
    out = frame.copy()
    ImageDraw.Draw(out).rounded_rectangle((0, 0, frame.width - 1, frame.height - 1), radius, outline=border, width=3)
    out.putalpha(mask)
    return out


def main():
    src, out = sys.argv[1], sys.argv[2]
    before = Image.open(f"{src}/before.png").convert("RGBA")
    after = Image.open(f"{src}/after.png").convert("RGBA")
    n = LOOP_MS * FPS // 1000
    with tempfile.TemporaryDirectory() as tmp:
        for i in range(n):
            rounded(render(i * 1000 / FPS, before, after)).save(f"{tmp}/f{i:04d}.png")
        # Filmstrip for review: every 100 ms, six per row, one cell = 100 ms.
        cells = [render(ms, before, after).convert("RGB").resize((130, 281)) for ms in range(0, LOOP_MS, 100)]
        strip = Image.new("RGB", (130 * 6, 281 * ((len(cells) + 5) // 6)), "black")
        for k, c in enumerate(cells):
            strip.paste(c, ((k % 6) * 130, (k // 6) * 281))
        strip.save(f"{src}/filmstrip.png")
        graph = ("[0:v]split[a][b];[a]palettegen=max_colors=128:stats_mode=diff:reserve_transparent=1[p];"
                 "[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle:alpha_threshold=128")
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-framerate", str(FPS),
                        "-i", f"{tmp}/f%04d.png", "-filter_complex", graph, "-loop", "0", out],
                       check=True)
        # Transparent corners stop ffmpeg from reusing unchanged pixels; gifsicle restores that.
        subprocess.run(["gifsicle", "-O3", "--batch", out], check=True)
    print(f"{out}: {os.path.getsize(out) // 1024} KB, {n} frames; filmstrip in {src}/filmstrip.png")


if __name__ == "__main__":
    main()
