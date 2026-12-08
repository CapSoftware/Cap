#!/usr/bin/env python3
"""Probe-branch helper only (never in a PR).

r10_capture.py shot <out.png>
    Grabs the whole screen.
r10_capture.py bar <screen.png> <out.png>
    Finds the recording bar by its red Stop control, crops a box around the
    bar with the running timer blanked, prints the box, a sha256 of the crop's
    pixels and the crop as base64 PNG, so two runs can be compared from logs.
r10_capture.py hash <image.png>
    Prints the sha256 of an image's pixels and the image as base64 PNG
    (downscaled to half size).
"""
import base64
import hashlib
import io
import sys

import numpy as np
from PIL import Image, ImageGrab


def emit(label, img):
    pixels = np.asarray(img.convert("RGB"))
    print(f"R10 {label} size={img.size[0]}x{img.size[1]} sha256={hashlib.sha256(pixels.tobytes()).hexdigest()}")
    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    print(f"R10 {label} png_base64={base64.b64encode(buf.getvalue()).decode()}")


def main():
    cmd = sys.argv[1]
    if cmd == "shot":
        ImageGrab.grab(all_screens=True).save(sys.argv[2])
        return
    img = Image.open(sys.argv[2]).convert("RGB")
    if cmd == "hash":
        emit("image", img.resize((img.size[0] // 2, img.size[1] // 2)))
        return
    a = np.asarray(img).astype(np.int16)
    r, g, b = a[..., 0], a[..., 1], a[..., 2]
    red = (r > 190) & (g < 110) & (b < 110)
    # The bar sits in the bottom third of a screen.
    red[: a.shape[0] * 2 // 3] = False
    ys, xs = np.nonzero(red)
    if len(xs) < 20:
        print("R10 bar found=no")
        return
    cx, cy = int(np.median(xs)), int(np.median(ys))
    scale = 2 if a.shape[1] >= 2560 and sys.platform == "darwin" else 1
    left, right = cx - 30 * scale, cx + 400 * scale
    top, bottom = cy - 26 * scale, cy + 26 * scale
    crop = img.crop((max(left, 0), max(top, 0), min(right, img.size[0]), min(bottom, img.size[1])))
    blank = Image.new("RGB", (52 * scale, 52 * scale), (0, 0, 0))
    crop.paste(blank, (40 * scale, 0))
    crop.save(sys.argv[3])
    print(f"R10 bar found=yes stop={cx},{cy} box={left},{top},{right},{bottom}")
    emit("bar", crop)


if __name__ == "__main__":
    main()
