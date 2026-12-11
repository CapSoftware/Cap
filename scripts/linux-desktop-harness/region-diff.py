#!/usr/bin/env python3
"""Usage: region-diff.py <shot.png> <reference.png> <x,y,width,height> [x,y,width,height ...]

Compares a screenshot pixel for pixel with one region of a reference
screenshot of the whole desktop. Rectangles after the first are left out of
the comparison (where Cap's own windows were). Prints
`size=<w>x<h> same=<n> changed=<n> skipped=<n> max=<n> [box=x,y,wxh]`, where
changed counts pixels that differ at all, max is the largest channel difference
and box bounds the changed pixels. Alpha is
ignored. Reads 8-bit RGB and RGBA PNGs without interlacing; needs no image
library."""
import struct
import sys
import zlib


def read_png(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        sys.exit(f"region-diff: {path} is not a PNG")
    position, idat, header = 8, [], None
    while position < len(data):
        length, kind = struct.unpack(">I4s", data[position : position + 8])
        body = data[position + 8 : position + 8 + length]
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat.append(body)
        position += 12 + length
    width, height, depth, colour, _, _, interlace = header
    if depth != 8 or colour not in (2, 6) or interlace:
        sys.exit(f"region-diff: {path} is not an 8-bit RGB(A) PNG without interlacing")
    channels = 3 if colour == 2 else 4
    stride = width * channels
    raw = zlib.decompress(b"".join(idat))
    rows, previous = [], bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        kind, row = raw[start], bytearray(raw[start + 1 : start + 1 + stride])
        if kind == 1:
            for i in range(channels, stride):
                row[i] = (row[i] + row[i - channels]) & 255
        elif kind == 2:
            for i in range(stride):
                row[i] = (row[i] + previous[i]) & 255
        elif kind == 3:
            for i in range(stride):
                left = row[i - channels] if i >= channels else 0
                row[i] = (row[i] + ((left + previous[i]) >> 1)) & 255
        elif kind == 4:
            for i in range(stride):
                left = row[i - channels] if i >= channels else 0
                up = previous[i]
                corner = previous[i - channels] if i >= channels else 0
                estimate = left + up - corner
                near_left, near_up, near_corner = abs(estimate - left), abs(estimate - up), abs(estimate - corner)
                if near_left <= near_up and near_left <= near_corner:
                    predictor = left
                elif near_up <= near_corner:
                    predictor = up
                else:
                    predictor = corner
                row[i] = (row[i] + predictor) & 255
        previous = row
        if channels == 4:
            row = bytearray(row)
            del row[3::4]
        rows.append(bytes(row))
    return width, height, rows


def rect(text):
    return [int(round(float(value))) for value in text.split(",")]


shot_width, shot_height, shot = read_png(sys.argv[1])
reference_width, reference_height, reference = read_png(sys.argv[2])
left, top, width, height = rect(sys.argv[3])
skips = [rect(text) for text in sys.argv[4:]]
if (shot_width, shot_height) != (width, height):
    print(f"size={shot_width}x{shot_height} same=0 changed={width * height} skipped=0 max=255")
    sys.exit(0)
if left < 0 or top < 0 or left + width > reference_width or top + height > reference_height:
    sys.exit("region-diff: the region is outside the reference")
same = changed = skipped = largest = 0
box = None
for y in range(height):
    a = shot[y]
    b = reference[top + y][left * 3 : (left + width) * 3]
    row_skips = [(sx - left, sx - left + sw) for sx, sy, sw, sh in skips if sy <= top + y < sy + sh]
    if a == b and not row_skips:
        same += width
        continue
    for x in range(width):
        if any(start <= x < end for start, end in row_skips):
            skipped += 1
            continue
        i = x * 3
        difference = max(abs(a[i] - b[i]), abs(a[i + 1] - b[i + 1]), abs(a[i + 2] - b[i + 2]))
        if difference:
            changed += 1
            largest = max(largest, difference)
            box = (x, y, x, y) if box is None else (min(box[0], x), min(box[1], y), max(box[2], x), max(box[3], y))
        else:
            same += 1
where = f" box={box[0]},{box[1]},{box[2] - box[0] + 1}x{box[3] - box[1] + 1}" if box else ""
print(f"size={width}x{height} same={same} changed={changed} skipped={skipped} max={largest}{where}")
