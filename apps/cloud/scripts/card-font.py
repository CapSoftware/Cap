"""Build public/card-font.bin: glyph bitmaps the worker draws page preview cards from.

Run from apps/cloud: uv run --with pillow==11.3.0 python3 scripts/card-font.py
"""

import json
import struct
import zlib
from pathlib import Path

from PIL import Image, ImageFont

ROOT = Path(__file__).resolve().parent.parent
FONTS = ROOT.parent / "web" / "lib" / "og" / "fonts"
FACES = {
    "brand": ("InstrumentSans-Medium.ttf", 30),
    "title": ("InstrumentSans-Medium.ttf", 68),
    "body": ("InstrumentSans-Regular.ttf", 34),
}
CHARS = (
    [chr(c) for c in range(0x20, 0x7F)]
    + [chr(c) for c in range(0xA0, 0x100)]
    + list("–—‘’“”•…€→")
)
ICON_SIZE = 64

blob = bytearray()
header = {"fonts": {}}
for name, (file, size) in FACES.items():
    font = ImageFont.truetype(str(FONTS / file), size)
    ascent, descent = font.getmetrics()
    glyphs = {}
    for char in CHARS:
        if char != " " and font.getmask(char).getbbox() is None:
            continue
        mask, (left, top) = font.getmask2(char, mode="L", anchor="ls")
        width, height = mask.size
        offset = len(blob)
        blob += bytes(mask)
        glyphs[str(ord(char))] = [
            round(font.getlength(char), 2),
            left,
            top,
            width,
            height,
            offset,
        ]
    header["fonts"][name] = {
        "size": size,
        "ascent": ascent,
        "descent": descent,
        "glyphs": glyphs,
    }

icon = Image.open(ROOT / "public" / "icon.png").convert("RGBA")
icon = icon.resize((ICON_SIZE, ICON_SIZE), Image.LANCZOS)
header["icon"] = {"size": ICON_SIZE, "offset": len(blob)}
blob += icon.tobytes()

meta = json.dumps(header, separators=(",", ":")).encode()
out = struct.pack("<I", len(meta)) + meta + bytes(blob)
(ROOT / "public" / "card-font.bin").write_bytes(zlib.compress(out, 9))
print(f"card-font.bin: {len(out)} bytes raw")
