#!/usr/bin/env python3
"""Fixtures and pixel tools for the Round-3 Settings and Main window proof."""
import hashlib
import json
import os
import shutil
import sys

from PIL import Image, ImageDraw


def draw_gradient(width, height, c1, c2):
	img = Image.new("RGB", (width, height))
	draw = ImageDraw.Draw(img)
	for y in range(height):
		t = y / float(max(1, height - 1))
		color = tuple(int(a + (b - a) * t) for a, b in zip(c1, c2))
		draw.line([(0, y), (width, y)], fill=color)
	pad_x = max(24, width // 14)
	pad_y = max(20, height // 10)
	mid = tuple(min(255, int((a + b) / 2) + 38) for a, b in zip(c1, c2))
	draw.rectangle([pad_x, pad_y, width - pad_x, height - pad_y], fill=mid)
	return img


def make_screenshots(shots_dir):
	os.makedirs(shots_dir, exist_ok=True)
	specs = [
		("Shot Alpha", (217, 119, 6), (251, 191, 36), 1781532000),
		("Shot Beta", (190, 24, 93), (244, 114, 182), 1781528400),
		("Shot Gamma", (67, 56, 202), (129, 140, 248), 1781524800),
		("Shot Delta", (13, 148, 136), (52, 211, 153), 1781521200),
	]
	for name, c1, c2, stamp in specs:
		bundle = os.path.join(shots_dir, f"{name}.cap")
		os.makedirs(bundle, exist_ok=True)
		meta = os.path.join(bundle, "recording-meta.json")
		png = os.path.join(bundle, "original.png")
		with open(meta, "w", encoding="utf-8") as f:
			json.dump({"pretty_name": name, "sharing": None, "fps": 0}, f, separators=(",", ":"))
		draw_gradient(640, 400, c1, c2).save(png, format="PNG")
		for p in (png, meta, bundle):
			os.utime(p, (stamp, stamp))


def sha256_file(path):
	h = hashlib.sha256()
	with open(path, "rb") as f:
		for chunk in iter(lambda: f.read(65536), b""):
			h.update(chunk)
	return h.hexdigest()


def parse_box(spec):
	if not spec or spec == "-":
		return None
	x, y, w, h = (int(round(float(v))) for v in spec.split(","))
	return (x, y, x + w, y + h)


def diff(base_path, head_path, box_a=None, box_b=None):
	a = Image.open(base_path).convert("RGBA")
	b = Image.open(head_path).convert("RGBA")
	if box_a:
		a = a.crop(box_a)
	if box_b or box_a:
		b = b.crop(box_b or box_a)
	if a.size != b.size:
		return (
			f"size_mismatch base={a.size[0]}x{a.size[1]} head={b.size[0]}x{b.size[1]} "
			f"diff_px=-1 diff_px_gt8=-1 max_diff=-1"
		)
	pa = a.tobytes()
	pb = b.tobytes()
	diff_px = 0
	diff_gt8 = 0
	max_diff = 0
	for i in range(0, len(pa), 4):
		d = max(abs(pa[i] - pb[i]), abs(pa[i + 1] - pb[i + 1]), abs(pa[i + 2] - pb[i + 2]), abs(pa[i + 3] - pb[i + 3]))
		if d:
			diff_px += 1
			if d > 8:
				diff_gt8 += 1
			if d > max_diff:
				max_diff = d
	return f"size={a.size[0]}x{a.size[1]} diff_px={diff_px} diff_px_gt8={diff_gt8} max_diff={max_diff}"


def header_clusters(path, band_top, band_bottom, skip_right=0):
	"""Column clusters of non-background pixels in a horizontal band.

	Returns "x0-x1" runs in image pixels. Background is the most common colour
	of the band; a column counts when any pixel differs from it by more than
	24 on any channel. Runs closer than 3px merge.
	"""
	img = Image.open(path).convert("RGB")
	w, h = img.size
	top = max(0, min(h, band_top))
	bottom = max(top + 1, min(h, band_bottom))
	band = img.crop((0, top, w - skip_right, bottom))
	counts = {}
	for px in band.getdata():
		counts[px] = counts.get(px, 0) + 1
	bg = max(counts.items(), key=lambda kv: kv[1])[0]
	bw, bh = band.size
	data = band.load()
	cols = []
	for x in range(bw):
		hit = False
		for y in range(bh):
			p = data[x, y]
			if max(abs(p[0] - bg[0]), abs(p[1] - bg[1]), abs(p[2] - bg[2])) > 24:
				hit = True
				break
		cols.append(hit)
	runs = []
	start = None
	for x, hit in enumerate(cols + [False]):
		if hit and start is None:
			start = x
		elif not hit and start is not None:
			if runs and start - runs[-1][1] <= 3:
				runs[-1] = (runs[-1][0], x - 1)
			else:
				runs.append((start, x - 1))
			start = None
	runs = [r for r in runs if r[1] - r[0] >= 2]
	return bg, runs


def blank_check(path):
	img = Image.open(path).convert("RGB")
	colors = img.getcolors(maxcolors=1 << 20)
	n = len(colors) if colors else (1 << 20)
	return f"{img.size[0]}x{img.size[1]} colors={n} blank={'1' if n < 12 else '0'}"


def find_ring(path):
	"""Centre of the selected mode button: a hollow blue ring about 30px across.

	Returns (cx, cy, w, h) in image pixels, or None. The ring is the 2px
	blue-500 outline around the selected 28px button in the mode pill.
	"""
	img = Image.open(path).convert("RGB")
	w, h = img.size
	px = img.load()
	mask = bytearray(w * h)
	for y in range(h):
		for x in range(w):
			r, g, b = px[x, y]
			if b >= 180 and r <= 110 and 90 <= g <= 175 and b - r >= 100:
				mask[y * w + x] = 1
	seen = bytearray(w * h)
	best = None
	for y in range(h):
		for x in range(w):
			i = y * w + x
			if not mask[i] or seen[i]:
				continue
			stack = [i]
			seen[i] = 1
			xs0 = xs1 = x
			ys0 = ys1 = y
			n = 0
			while stack:
				j = stack.pop()
				n += 1
				jx, jy = j % w, j // w
				xs0, xs1 = min(xs0, jx), max(xs1, jx)
				ys0, ys1 = min(ys0, jy), max(ys1, jy)
				for k in (j - 1, j + 1, j - w, j + w):
					if 0 <= k < w * h and not seen[k] and mask[k] and abs((k % w) - jx) <= 1:
						seen[k] = 1
						stack.append(k)
			bw, bh = xs1 - xs0 + 1, ys1 - ys0 + 1
			if 24 <= bw <= 80 and 24 <= bh <= 80 and abs(bw - bh) <= 4 and n < 0.6 * bw * bh:
				cand = ((xs0 + xs1) // 2, (ys0 + ys1) // 2, bw, bh)
				if best is None or cand[1] < best[1]:
					best = cand
	return best


def armed(path, lx, ly, scale):
	"""Is the tile whose label centre is (lx, ly) armed (blue fill)?

	Samples tile background left of and above the label, clear of the icon
	and the label glyphs. Armed tiles are tinted blue; idle ones are grey.
	"""
	img = Image.open(path).convert("RGB")
	s = scale
	pts = []
	for dx in range(-40 * s, -26 * s, 2):
		for dy in range(-22 * s, -12 * s, 2):
			x, y = lx + dx, ly + dy
			if 0 <= x < img.width and 0 <= y < img.height:
				pts.append(img.getpixel((x, y)))
	if not pts:
		return "armed=? tint=?"
	r = sum(p[0] for p in pts) / len(pts)
	b = sum(p[2] for p in pts) / len(pts)
	tint = b - r
	return f"armed={1 if tint > 12 else 0} tint={tint:.1f}"


def main():
	cmd = sys.argv[1]
	if cmd == "armed":
		print(armed(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]) if len(sys.argv) > 5 else 1))
		return
	if cmd == "ring":
		r = find_ring(sys.argv[2])
		print("none" if r is None else f"{r[0]} {r[1]} {r[2]} {r[3]}")
		return
	if cmd == "make-screenshots":
		make_screenshots(sys.argv[2])
	elif cmd == "diff":
		box_a = parse_box(sys.argv[4]) if len(sys.argv) > 4 else None
		box_b = parse_box(sys.argv[5]) if len(sys.argv) > 5 else None
		print(diff(sys.argv[2], sys.argv[3], box_a, box_b))
	elif cmd == "crop":
		img = Image.open(sys.argv[2])
		box = parse_box(sys.argv[4])
		img.crop(box).save(sys.argv[3])
	elif cmd == "clusters":
		bg, runs = header_clusters(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]) if len(sys.argv) > 5 else 0)
		gaps = [runs[i + 1][0] - runs[i][1] - 1 for i in range(len(runs) - 1)]
		print(
			"bg=#%02x%02x%02x runs=%s gaps=%s"
			% (bg[0], bg[1], bg[2], ",".join(f"{a}-{b}" for a, b in runs) or "none", ",".join(map(str, gaps)) or "none")
		)
	elif cmd == "blank":
		print(blank_check(sys.argv[2]))
	elif cmd == "sha":
		print(sha256_file(sys.argv[2]))
	else:
		sys.exit(64)


if __name__ == "__main__":
	main()
