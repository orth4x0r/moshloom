"""Draw the icon and logo files the program embeds from the SVGs in native/assets/brand.

    pip install pillow resvg_py
    python native/scripts/make_brand.py

Writes icon.ico, icon_256.png, icon_64.rgba (the windows' icon) and wordmark.rgba (the logo in the
top bar) to native/assets.
"""

import io
import struct
from pathlib import Path

import resvg_py
from PIL import Image, ImageDraw

ASSETS = Path(__file__).resolve().parent.parent / "assets"
BRAND = ASSETS / "brand"
# Icon size: a pad's side and the gap between pads, in whole pixels so that small icons are sharp.
PADS = {
    16: (4, 1),
    20: (4, 2),
    24: (6, 1),
    32: (8, 1),
    40: (8, 2),
    48: (10, 2),
    64: (12, 4),
}
LARGE = (128, 256)  # drawn from icon.svg
GROUND, OFF, ON, LIVE = "#17171a", "#2e2e35", "#f0f0f2", "#5ee6c8"  # as in icon.svg
GRID = ((ON, LIVE, ON), (ON, OFF, ON), (OFF, ON, OFF))
WORDMARK_HEIGHT = 48  # as in WORDMARK_SIZE in mosh-app/src/icon.rs


def draw(name, height):
    svg = (BRAND / name).read_text(encoding="utf-8")
    png = resvg_py.svg_to_bytes(svg_string=svg, height=height)
    return Image.open(io.BytesIO(bytes(png))).convert("RGBA")


def small_icon(size):
    pad, gap = PADS[size]
    margin = (size - 3 * pad - 2 * gap) // 2
    big = Image.new("RGBA", (size * 8, size * 8))
    ImageDraw.Draw(big).rounded_rectangle(
        (0, 0, size * 8 - 1, size * 8 - 1), radius=size * 8 * 0.2, fill=GROUND
    )
    icon = big.resize((size, size), Image.Resampling.BOX)
    draw_on = ImageDraw.Draw(icon)
    for row, colours in enumerate(GRID):
        for column, colour in enumerate(colours):
            x, y = margin + column * (pad + gap), margin + row * (pad + gap)
            draw_on.rectangle((x, y, x + pad - 1, y + pad - 1), fill=colour)
    return icon


def png_bytes(image):
    out = io.BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def ico(images):
    data = [png_bytes(image) for image in images]
    offset = 6 + 16 * len(data)
    head = struct.pack("<HHH", 0, 1, len(data))
    for image, body in zip(images, data):
        side = image.width % 256  # 0 means 256
        head += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(body), offset)
        offset += len(body)
    return head + b"".join(data)


def main():
    icons = {s: small_icon(s) for s in PADS} | {s: draw("icon.svg", s) for s in LARGE}
    (ASSETS / "icon.ico").write_bytes(ico(list(icons.values())))
    (ASSETS / "icon_256.png").write_bytes(png_bytes(icons[256]))
    (ASSETS / "icon_64.rgba").write_bytes(icons[64].tobytes())
    wordmark = draw("wordmark.svg", WORDMARK_HEIGHT)
    (ASSETS / "wordmark.rgba").write_bytes(wordmark.tobytes())
    print("wordmark.rgba is", wordmark.size)


if __name__ == "__main__":
    main()
