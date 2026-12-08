"""compare.py <dir> <os>: differing-pixel counts between the D4 stills."""
import os
import sys

from PIL import Image, ImageChops

root, os_name = sys.argv[1], sys.argv[2]


def load(name):
    return Image.open(os.path.join(root, name)).convert("RGBA")


def diff(a, b):
    left, right = load(a), load(b)
    if left.size != right.size:
        return f"size differs {left.size} vs {right.size}"
    delta = ImageChops.difference(left, right)
    count = sum(1 for pixel in delta.getdata() if any(pixel))
    box = delta.getbbox()
    return f"{count} of {left.size[0] * left.size[1]} pixels differ, bbox {box}"


shas = {side: open(os.path.join(root, f"{side}-sha.txt")).read().strip() for side in ("base", "head")}
print(f"D4 {os_name} base checkout {shas['base']}, head checkout {shas['head']}")
for a, b, label in (
    ("base-1.png", "head-1.png", "base vs head (run 1)"),
    ("base-2.png", "head-2.png", "base vs head (run 2)"),
    ("base-1.png", "base-2.png", "noise base run 1 vs 2"),
    ("head-1.png", "head-2.png", "noise head run 1 vs 2"),
):
    print(f"D4 {os_name} {label}: {diff(a, b)}")
