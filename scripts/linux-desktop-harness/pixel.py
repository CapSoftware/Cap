#!/usr/bin/env python3
"""Usage: pixel.py <image.png> <x fraction> <y fraction>

Prints `r,g,b` of the pixel at that fraction of the image's width and height."""
import os
import sys

source_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "region-diff.py")
# region-diff.py runs its comparison at import; only its reader is wanted.
namespace = {}
exec(compile(open(source_path).read().split("\ndef rect(")[0], source_path, "exec"), namespace)
width, height, rows = namespace["read_png"](sys.argv[1])
x = min(int(width * float(sys.argv[2])), width - 1)
y = min(int(height * float(sys.argv[3])), height - 1)
row = rows[y]
print(f"{row[x * 3]},{row[x * 3 + 1]},{row[x * 3 + 2]}")
