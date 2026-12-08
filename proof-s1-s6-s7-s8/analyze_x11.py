import json
import sys
from pathlib import Path
from PIL import Image


def is_black(rgb: tuple[int, int, int]) -> bool:
	return rgb[0] < 12 and rgb[1] < 12 and rgb[2] < 12


def is_root_bg(rgb: tuple[int, int, int]) -> bool:
	return abs(rgb[0] - 0x7A) <= 18 and abs(rgb[1] - 0xA2) <= 18 and abs(rgb[2] - 0xF7) <= 18


def analyze_image(png_path: Path, border: int) -> dict:
	img = Image.open(png_path).convert("RGB")
	w, h = img.size
	px = img.load()
	wx0, wy0 = border, border
	wx1, wy1 = w - border - 1, h - border - 1

	corners = {
		"tl": (wx0, wy0, 1, 1),
		"tr": (wx1, wy0, -1, 1),
		"bl": (wx0, wy1, 1, -1),
		"br": (wx1, wy1, -1, -1),
	}
	out = {}
	total_black = 0
	total_root_tips = 0
	for name, (cx, cy, dx, dy) in corners.items():
		tip_rgb = px[cx + dx * 1, cy + dy * 1]
		black_cnt = 0
		root_cnt = 0
		for oy in range(16):
			for ox in range(16):
				if ox + oy < 14:
					rgb = px[cx + dx * ox, cy + dy * oy]
					if is_black(rgb):
						black_cnt += 1
					if is_root_bg(rgb):
						root_cnt += 1
		total_black += black_cnt
		if is_root_bg(tip_rgb):
			total_root_tips += 1
		out[name] = {
			"tip": tip_rgb,
			"black_px": black_cnt,
			"root_px": root_cnt,
		}
	return {
		"img_size": f"{w}x{h}",
		"win_size": f"{w - 2 * border}x{h - 2 * border}",
		"total_black_corner_px": total_black,
		"rounded_root_tips": total_root_tips,
		"corners": out,
	}


def main() -> None:
	meta_path = Path(sys.argv[1])
	out_path = Path(sys.argv[2])
	entries = json.loads(meta_path.read_text(encoding="utf-8"))
	lines = [
		"| mode | build | theme | cm_owner | geom | black_corner_px | rounded_tips | tl_tip | tr_tip | bl_tip | br_tip |",
		"|---|---|---|---|---|---:|---:|---|---|---|---|",
	]
	for entry in entries:
		png = Path(entry["png"])
		border = int(entry["border"])
		if not png.is_file():
			lines.append(
				f"| {entry['mode']} | {entry['build']} | {entry['theme']} | {entry['cm_owner']} | MISSING | - | - | - | - | - | - |"
			)
			continue
		res = analyze_image(png, border)
		c = res["corners"]
		lines.append(
			f"| {entry['mode']} | {entry['build']} | {entry['theme']} | {entry['cm_owner']} | "
			f"{entry['geom']} | {res['total_black_corner_px']} | {res['rounded_root_tips']}/4 | "
			f"{c['tl']['tip']}({c['tl']['black_px']}b) | {c['tr']['tip']}({c['tr']['black_px']}b) | "
			f"{c['bl']['tip']}({c['bl']['black_px']}b) | {c['br']['tip']}({c['br']['black_px']}b) |"
		)
	text = "\n".join(lines) + "\n"
	out_path.write_text(text, encoding="utf-8")
	print(text)


if __name__ == "__main__":
	main()
