#!/usr/bin/env python3
"""Usage: fixture-png.py <out.png> <width> <height> [x offset] [y offset] [invert]

Writes a picture where no two places look alike (red follows x, green
follows y, blue the 256-pixel tile), for a wallpaper that tells displays and
areas apart. With offsets, the picture is that part of a larger one; with
`invert`, every channel is inverted (a second picture, still with no repeats)."""
import struct
import sys
import zlib

path, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
dx = int(sys.argv[4]) if len(sys.argv) > 4 else 0
dy = int(sys.argv[5]) if len(sys.argv) > 5 else 0
invert = len(sys.argv) > 6 and sys.argv[6] == "invert"
rows = []
for y in range(dy, dy + height):
    row = bytearray(b"\0")
    for x in range(dx, dx + width):
        pixel = (x & 255, y & 255, ((x >> 8) * 16 + (y >> 8)) & 255)
        row += bytes(255 - value for value in pixel) if invert else bytes(pixel)
    rows.append(bytes(row))


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


with open(path, "wb") as file:
    file.write(b"\x89PNG\r\n\x1a\n")
    file.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
    file.write(chunk(b"IDAT", zlib.compress(b"".join(rows), 6)))
    file.write(chunk(b"IEND", b""))
