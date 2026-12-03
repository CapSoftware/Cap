#!/usr/bin/env python3
"""Usage: fixture-png.py <out.png> <width> <height>

Writes a picture where no two places look alike (red follows x, green
follows y, blue the 256-pixel tile), for a wallpaper that tells displays and
areas apart."""
import struct
import sys
import zlib

path, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
rows = []
for y in range(height):
    row = bytearray(b"\0")
    for x in range(width):
        row += bytes((x & 255, y & 255, ((x >> 8) * 16 + (y >> 8)) & 255))
    rows.append(bytes(row))


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


with open(path, "wb") as file:
    file.write(b"\x89PNG\r\n\x1a\n")
    file.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
    file.write(chunk(b"IDAT", zlib.compress(b"".join(rows), 6)))
    file.write(chunk(b"IEND", b""))
