#!/usr/bin/env python3
# corpus.py <repo root> <out dir>: builds the fixed quality corpus (PNG, sRGB, no metadata).
# Real images come from files already in the repo (UI screenshots, photos); the rest is drawn here
# so the corpus is reproducible on any runner with Pillow + DejaVu fonts. Large sources are
# cropped to at most 2560x1600 so one image never dominates the totals.
import os
import sys

from PIL import Image, ImageDraw, ImageFont

repo, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
MAX = (2560, 1600)


def save(name, im):
    im = im.convert("RGBA")
    if im.getchannel("A").getextrema()[0] == 255:
        im = im.convert("RGB")
    if im.width > MAX[0] or im.height > MAX[1]:
        x = max(0, (im.width - MAX[0]) // 2)
        y = max(0, (im.height - MAX[1]) // 2)
        im = im.crop((x, y, x + min(im.width, MAX[0]), y + min(im.height, MAX[1])))
    im.save(os.path.join(out, name + ".png"))
    print(f"{name}: {im.width}x{im.height} {im.mode}")


REAL = [
    # name, path, kind
    ("ui-status-desktop", "apps/status/screenshots/desktop.png"),
    ("ui-extension-share", "apps/chrome-extension/store-assets/screenshot-5-share.png"),
    ("ui-camera-full", "apps/desktop-gpui/docs/camera-full.png"),
    ("ui-landing-cover", "apps/web/public/landing-cover.png"),
    ("ui-dashboard", "apps/web/public/app/capdashboard.webp"),
    ("photo-tahoe-light", "apps/desktop-gpui/assets/backgrounds/macOS/tahoe-light.jpg"),
    ("photo-dark", "apps/desktop-gpui/assets/backgrounds/dark/5.jpg"),
    ("photo-city", "apps/desktop-gpui/assets/backgrounds/cities/london.jpg"),
]
for name, rel in REAL:
    p = os.path.join(repo, rel)
    if os.path.exists(p):
        save(name, Image.open(p))
    else:
        print(f"missing {rel}")


def font(size, bold=False):
    for f in ("/usr/share/fonts/truetype/dejavu/DejaVuSans%s.ttf" % ("-Bold" if bold else ""),
              "/System/Library/Fonts/SFNS.ttf", "/Library/Fonts/Arial.ttf"):
        if os.path.exists(f):
            return ImageFont.truetype(f, size)
    return ImageFont.load_default()


LOREM = ("Screenshots should be fast, reliable, sharp and small. The quick brown fox jumps over the "
         "lazy dog. 0123456789 Settings General Shortcuts Output Format PNG JPEG WebP Quality ")


def ui(scale, dark):
    w, h = 1440 * scale, 900 * scale
    bg, panel, fg, sub, acc = ((30, 30, 32), (44, 44, 48), (236, 236, 240), (150, 150, 158), (71, 133, 255)) if dark else \
        ((246, 246, 248), (255, 255, 255), (24, 24, 28), (110, 110, 120), (71, 133, 255))
    im = Image.new("RGB", (w, h), bg)
    d = ImageDraw.Draw(im)
    d.rectangle([0, 0, w, 52 * scale], fill=panel)
    for i in range(3):
        d.ellipse([(16 + i * 22) * scale, 18 * scale, (30 + i * 22) * scale, 32 * scale], fill=[(255, 95, 86), (255, 189, 46), (39, 201, 63)][i])
    d.rectangle([0, 52 * scale, 260 * scale, h], fill=panel)
    f, fb, fs = font(15 * scale), font(15 * scale, True), font(13 * scale)
    for i, item in enumerate(["General", "Shortcuts", "Screenshots", "Output", "Recording", "Uploads", "Advanced"]):
        y = (80 + i * 36) * scale
        if i == 2:
            d.rounded_rectangle([12 * scale, y - 8 * scale, 248 * scale, y + 24 * scale], 8 * scale, fill=acc)
        d.text((28 * scale, y), item, font=fb if i == 2 else f, fill=(255, 255, 255) if i == 2 else fg)
    y = 90 * scale
    for row in range(12):
        d.rounded_rectangle([290 * scale, y, (w - 30 * scale), y + 52 * scale], 10 * scale, fill=panel)
        d.text((310 * scale, y + 8 * scale), LOREM[row * 7:row * 7 + 38], font=fb, fill=fg)
        d.text((310 * scale, y + 29 * scale), LOREM[row * 11:row * 11 + 70], font=fs, fill=sub)
        d.rounded_rectangle([(w - 90 * scale), y + 16 * scale, (w - 50 * scale), y + 36 * scale], 10 * scale, fill=acc if row % 3 else sub)
        y += 62 * scale
    return im


def text_page(scale):
    w, h = 1200 * scale, 1500 * scale
    im = Image.new("RGB", (w, h), (255, 255, 255))
    d = ImageDraw.Draw(im)
    f, fh = font(16 * scale), font(28 * scale, True)
    d.text((60 * scale, 40 * scale), "Release notes and documentation", font=fh, fill=(20, 20, 20))
    y = 100 * scale
    i = 0
    while y < h - 40 * scale:
        d.text((60 * scale, y), (LOREM * 3)[i % 90:i % 90 + 110], font=f, fill=(40, 40, 40))
        y += 26 * scale
        i += 13
    return im


def gradient():
    w, h = 1920, 1080
    im = Image.new("RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = (int(255 * x / w), int(180 * y / h + 40), int(255 - 200 * x / w))
    return im


def code_editor():
    w, h = 1600, 1000
    im = Image.new("RGB", (w, h), (30, 30, 30))
    d = ImageDraw.Draw(im)
    f = font(15)
    cols = [(86, 156, 214), (206, 145, 120), (78, 201, 176), (220, 220, 170), (212, 212, 212)]
    for i in range(48):
        d.text((20, 10 + i * 20), f"{i + 1:4}", font=f, fill=(110, 110, 110))
        x = 80
        for j, tok in enumerate(("fn capture(target: Target) -> Result<Image> { let image = grab(&target)?; " * 2).split(" ")[(i % 5):(i % 5) + 9]):
            d.text((x, 10 + i * 20), tok, font=f, fill=cols[(i + j) % len(cols)])
            x += 10 * len(tok) + 9
    return im


def translucent_window():
    # A window shot shape: content with rounded corners and a soft shadow on transparency.
    w, h = 1300, 900
    im = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    sh = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(sh).rounded_rectangle([60, 70, w - 60, h - 40], 24, fill=(0, 0, 0, 110))
    from PIL import ImageFilter
    sh = sh.filter(ImageFilter.GaussianBlur(24))
    im.alpha_composite(sh)
    content = ui(1, False).resize((w - 140, h - 140)).convert("RGBA")
    mask = Image.new("L", content.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, content.width - 1, content.height - 1], 18, fill=255)
    im.paste(content, (70, 60), mask)
    return im


save("synthetic-ui-light-1x", ui(1, False))
save("synthetic-ui-dark-1x", ui(1, True))
save("synthetic-ui-light-2x", ui(2, False))
save("synthetic-text-2x", text_page(2))
save("synthetic-gradient", gradient())
save("synthetic-code-dark", code_editor())
save("synthetic-window-alpha", translucent_window())
