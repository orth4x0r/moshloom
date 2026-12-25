"""Draw the icon and logo files the program embeds from the SVGs in native/assets/brand.

    pip install pillow resvg_py
    python native/scripts/make_brand.py

Writes icon.ico, icon_256.png, icon_64.rgba (the windows' icon) and wordmark.rgba (the name in the
top bar) to native/assets.
"""

import io
import struct
from pathlib import Path

import resvg_py
from PIL import Image

ASSETS = Path(__file__).resolve().parent.parent / "assets"
BRAND = ASSETS / "brand"
SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
SMALL = 24  # up to here the icon is drawn from icon-small.svg
WORDMARK_HEIGHT = 48  # as in WORDMARK_SIZE in mosh-app/src/icon.rs


def draw(name, height):
    svg = (BRAND / name).read_text(encoding="utf-8")
    png = resvg_py.svg_to_bytes(svg_string=svg, height=height)
    return Image.open(io.BytesIO(bytes(png))).convert("RGBA")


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
    icons = {s: draw("icon-small.svg" if s <= SMALL else "icon.svg", s) for s in SIZES}
    (ASSETS / "icon.ico").write_bytes(ico(list(icons.values())))
    (ASSETS / "icon_256.png").write_bytes(png_bytes(icons[256]))
    (ASSETS / "icon_64.rgba").write_bytes(icons[64].tobytes())
    wordmark = draw("wordmark.svg", WORDMARK_HEIGHT)
    (ASSETS / "wordmark.rgba").write_bytes(wordmark.tobytes())
    print("wordmark.rgba is", wordmark.size)


if __name__ == "__main__":
    main()
