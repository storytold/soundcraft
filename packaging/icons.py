#!/usr/bin/env python3
"""Make every app icon from the Orion-Studio logo, assets/app-icon/orion-logo.png.

Needs Python with Pillow, and cargo for the .ico. The outputs are committed, so builds and packaging never need this.

    python3 packaging/icons.py

The logo is white and silver on nothing, so a dark disc is put behind it: else it would vanish on a light taskbar. Up to 48 px
its lines are drawn thicker, or the constellation would vanish too.
"""

import base64
import io
import pathlib
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
DIR = ROOT / "assets/app-icon"
NAME = "io.github.declic29.orion-studio"
TOP, BOTTOM = (0x1C, 0x2C, 0x48), (0x0B, 0x12, 0x20)
# How wide the filter that thickens the lines is, for each small size.
THICKER = {16: 9, 20: 7, 24: 7, 32: 5, 40: 3, 48: 3}


def square(image):
    image = image.crop(image.getchannel("A").point(lambda a: 255 if a > 8 else 0).getbbox())
    side = max(image.size)
    out = Image.new("RGBA", (side, side))
    out.alpha_composite(image, ((side - image.width) // 2, (side - image.height) // 2))
    return out


def disc(side):
    big = side * 4
    mask = Image.new("L", (big, big))
    ImageDraw.Draw(mask).ellipse((big * 0.012, big * 0.012, big * 0.988, big * 0.988), fill=255)
    out = Image.new("RGBA", (side, side))
    for y in range(side):
        color = tuple(int(a + (b - a) * y / side) for a, b in zip(TOP, BOTTOM))
        out.paste(color + (255,), (0, y, side, y + 1))
    out.putalpha(mask.resize((side, side), Image.LANCZOS))
    return out


LOGO = square(Image.open(DIR / "orion-logo.png").convert("RGBA"))


def icon(size, margin=0.0):
    """The icon at `size`, with a transparent margin of this share of it on each side."""
    logo = LOGO
    if size in THICKER:
        logo = logo.convert("RGBa").filter(ImageFilter.MaxFilter(THICKER[size])).convert("RGBA")
    art = disc(LOGO.width)
    art.alpha_composite(logo)
    inner = round(size * (1 - 2 * margin))
    # With the colours multiplied by their opacity, so the edge gets no fringe.
    art = art.convert("RGBa").resize((inner, inner), Image.LANCZOS).convert("RGBA")
    out = Image.new("RGBA", (size, size))
    out.alpha_composite(art, ((size - inner) // 2, (size - inner) // 2))
    return out


def main():
    icon(1024).save(DIR / "orion-1024.png", optimize=True)
    # Apple's grid: an 824/1024 body.
    icon(512, 100 / 1024).save(DIR / "orion-macos-512.png", optimize=True)
    icon(1024, 100 / 1024).save(DIR / "orion-studio.icns")
    for size in (16, 24, 32, 48, 64, 128, 256, 512):
        icon(size).save(DIR / f"hicolor/{size}x{size}/apps/{NAME}.png", optimize=True)
    png = io.BytesIO()
    icon(512).save(png, "PNG", optimize=True)
    data = base64.b64encode(png.getvalue()).decode()
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512"><image width="512" height="512" href="data:image/png;base64,{data}"/></svg>\n'
    for path in ("icon.svg", f"hicolor/scalable/apps/{NAME}.svg"):
        (DIR / path).write_text(svg)
    with tempfile.TemporaryDirectory() as tmp:
        parts = []
        for size in (16, 20, 24, 32, 40, 48, 64, 128, 256):
            parts.append(f"{tmp}/{size}.png")
            icon(size).save(parts[-1], optimize=True)
        subprocess.run(["cargo", "run", "-q", "-p", "xtask", "--", "ico", str(DIR / "orion-studio.ico"), *parts], cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
