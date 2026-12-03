#!/usr/bin/env python3
"""Usage: text-fixture.py <out.png> <width> <height> <monitors json>

A white desktop with two known lines of text and a QR code at the same place
on every monitor (offsets TEXT and QR below, in the monitor's own points), for
Capture Text to read. Needs Pillow and qrcode."""
import json
import sys

import qrcode
from PIL import Image, ImageDraw, ImageFont

LINES = (
    "Screenshots are saved to your Desktop by default.",
    "Press Escape at any time to cancel the capture.",
)
LINK = "https://cap.so/e2e-qr-check"
TEXT = (300, 300)
QR = (300, 420)

out, width, height, monitors = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), json.loads(sys.argv[4])
left = min(m[0] for m in monitors)
top = min(m[1] for m in monitors)
image = Image.new("RGB", (width, height), (255, 255, 255))
draw = ImageDraw.Draw(image)
font = ImageFont.truetype("DejaVuSans.ttf", 18)
code = qrcode.QRCode(border=2, box_size=8)
code.add_data(LINK)
code.make(fit=True)
qr = code.make_image(fill_color="black", back_color="white").convert("RGB")
for x, y, _, _, _ in monitors:
    ox, oy = x - left, y - top
    for index, line in enumerate(LINES):
        draw.text((ox + TEXT[0], oy + TEXT[1] + 4 + index * 36), line, font=font, fill=(30, 30, 30))
    image.paste(qr, (ox + QR[0], oy + QR[1]))
image.save(out)
