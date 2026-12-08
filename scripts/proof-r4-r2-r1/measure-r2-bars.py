import os
import sys
from PIL import Image


def is_red_stop(r, g, b, a):
	return a > 200 and r > 170 and g < 110 and b < 110 and (r - max(g, b)) > 75


def color_dist(c1, c2):
	return abs(c1[0] - c2[0]) + abs(c1[1] - c2[1]) + abs(c1[2] - c2[2])


def measure_real_controls(img, win_w):
	w, h = img.size
	px = img.load()
	scale = (w / float(win_w)) if win_w > 0 else 1.0
	red_ys = []
	for y in range(h):
		for x in range(w):
			r, g, b, a = px[x, y]
			if is_red_stop(r, g, b, a):
				red_ys.append(y)
	y_mid = int(sum(red_ys) / len(red_ys)) if red_ys else h // 2
	band_lo = max(0, y_mid - max(2, int(4 * scale)))
	band_hi = min(h - 1, y_mid + max(2, int(4 * scale)))
	left = w
	right = -1
	for x in range(w):
		opaque = 0
		for y in range(band_lo, band_hi + 1):
			if px[x, y][3] >= 220:
				opaque += 1
		if opaque >= (band_hi - band_lo + 1) * 0.6:
			if x < left:
				left = x
			if x > right:
				right = x
	if right < left:
		return (w, h, scale, -1, -1, 0, 0.0, len(red_ys))
	width_px = right - left + 1
	return (w, h, scale, left, right, width_px, width_px / scale, len(red_ys))


def measure_demo_pill(img, win_w):
	w, h = img.size
	px = img.load()
	scale = (w / float(win_w)) if win_w > 0 else 1.0
	x_search_lo = int(w * 0.35)
	x_search_hi = int(w * 0.98)
	y_search_lo = int(h * 0.20)
	y_search_hi = int(h * 0.85)
	red_pts = []
	for y in range(y_search_lo, y_search_hi):
		for x in range(x_search_lo, x_search_hi):
			r, g, b, a = px[x, y]
			if is_red_stop(r, g, b, a):
				red_pts.append((x, y))
	if not red_pts:
		return (w, h, scale, -1, -1, 0, 0.0, 0)
	red_x = int(sum(p[0] for p in red_pts) / len(red_pts))
	y_mid = int(sum(p[1] for p in red_pts) / len(red_pts))
	probe_y = max(0, y_mid - int(32 * scale))
	bg_samples = []
	for dx in (-20, 0, 20, 40, 80):
		sx = min(w - 1, max(0, red_x + int(dx * scale)))
		bg_samples.append(px[sx, probe_y][:3])
	bg_r = sorted(c[0] for c in bg_samples)[len(bg_samples) // 2]
	bg_g = sorted(c[1] for c in bg_samples)[len(bg_samples) // 2]
	bg_b = sorted(c[2] for c in bg_samples)[len(bg_samples) // 2]
	bg_rgb = (bg_r, bg_g, bg_b)

	band_lo = max(0, y_mid - max(2, int(4 * scale)))
	band_hi = min(h - 1, y_mid + max(2, int(4 * scale)))
	y_rows = list(range(band_lo, band_hi + 1))

	def col_is_stage_bg(x):
		matches = 0
		for y in y_rows:
			if color_dist(px[x, y][:3], bg_rgb) <= 8:
				matches += 1
		return matches >= len(y_rows) * 0.85

	run_len = max(4, int(5 * scale))

	def is_outside(x, step):
		for k in range(run_len):
			cx = x + step * k
			if cx < x_search_lo or cx >= x_search_hi:
				return True
			if not col_is_stage_bg(cx):
				return False
		return True

	left = red_x
	x = red_x
	while x >= x_search_lo:
		if is_outside(x, -1):
			left = x + 1
			break
		x -= 1
	right = red_x
	x = red_x
	while x < x_search_hi:
		if is_outside(x, 1):
			right = x - 1
			break
		x += 1
	if right <= left:
		return (w, h, scale, left, right, 0, 0.0, len(red_pts))
	width_px = right - left + 1
	return (w, h, scale, left, right, width_px, width_px / scale, len(red_pts))


def main():
	manifest_path = sys.argv[1]
	out_path = sys.argv[2]
	lines = [
		"| still                                      | img_dims   | scale | pill_left | pill_right | pill_width_px | pill_width_pt | red_px |",
		"|--------------------------------------------|------------|-------|-----------|------------|---------------|---------------|--------|",
	]
	with open(manifest_path, encoding="utf-8") as f:
		for raw in f:
			raw = raw.strip()
			if not raw:
				continue
			kind, path, win_w = raw.split("|")
			win_w = float(win_w)
			img = Image.open(path).convert("RGBA")
			if kind == "real":
				w, h, scale, l, r, wpx, wpt, rpx = measure_real_controls(img, win_w)
			else:
				w, h, scale, l, r, wpx, wpt, rpx = measure_demo_pill(img, win_w)
			lines.append(
				f"| {os.path.basename(path):<42} | {f'{w}x{h}':<10} | {scale:5.2f} | {l:9d} | {r:10d} | {wpx:13d} | {wpt:13.1f} | {rpx:6d} |"
			)
	with open(out_path, "w", encoding="utf-8") as out:
		out.write("\n".join(lines) + "\n")
	print("\n".join(lines))


if __name__ == "__main__":
	main()
