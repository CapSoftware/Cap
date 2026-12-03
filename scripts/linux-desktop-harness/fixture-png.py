#!/usr/bin/env python3
"""Usage: fixture-png.py <out.png> <width> <height> [x offset] [y offset]

Writes a picture where no two places look alike (red follows x, green
follows y, blue the 256-pixel tile), for a wallpaper that tells displays and
areas apart. With offsets, the picture is that part of a larger one."""
import struct
import sys
import zlib

path, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
dx = int(sys.argv[4]) if len(sys.argv) > 4 else 0
dy = int(sys.argv[5]) if len(sys.argv) > 5 else 0
rows = []
for y in range(dy, dy + height):
    row = bytearray(b"\0")
    for x in range(dx, dx + width):
        row += bytes((x & 255, y & 255, ((x >> 8) * 16 + (y >> 8)) & 255))
    rows.append(bytes(row))


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


with open(path, "wb") as file:
    file.write(b"\x89PNG\r\n\x1a\n")
    file.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
    file.write(chunk(b"IDAT", zlib.compress(b"".join(rows), 6)))
    file.write(chunk(b"IEND", b""))
