#!/usr/bin/env python3
import hashlib
import json
import os
import shutil
import subprocess
import sys
from PIL import Image, ImageDraw


def draw_gradient(width: int, height: int, c1: tuple[int, int, int], c2: tuple[int, int, int]) -> Image.Image:
	img = Image.new("RGB", (width, height))
	px = img.load()
	for y in range(height):
		t = y / float(max(1, height - 1))
		r = int(c1[0] + (c2[0] - c1[0]) * t)
		g = int(c1[1] + (c2[1] - c1[1]) * t)
		b = int(c1[2] + (c2[2] - c1[2]) * t)
		for x in range(width):
			px[x, y] = (r, g, b)
	draw = ImageDraw.Draw(img)
	pad_x = max(24, width // 14)
	pad_y = max(20, height // 10)
	mid = tuple(min(255, int((a + b) / 2) + 38) for a, b in zip(c1, c2))
	draw.rectangle([pad_x, pad_y, width - pad_x, height - pad_y], fill=mid)
	return img


def set_fixed_time(path: str, touch_stamp: str) -> None:
	subprocess.run(["touch", "-t", touch_stamp, path], check=False)


def make_assets(assets_dir: str) -> None:
	seed_dir = os.path.join(assets_dir, "seed")
	os.makedirs(seed_dir, exist_ok=True)
	draw_gradient(640, 360, (67, 56, 202), (129, 140, 248)).save(
		os.path.join(assets_dir, "studio.jpg"), format="JPEG", quality=92
	)
	draw_gradient(640, 360, (13, 148, 136), (52, 211, 153)).save(
		os.path.join(assets_dir, "instant.jpg"), format="JPEG", quality=92
	)
	draw_gradient(640, 400, (232, 74, 95), (255, 132, 124)).save(
		os.path.join(seed_dir, "01_coral.png"), format="PNG"
	)
	draw_gradient(640, 400, (217, 119, 6), (251, 191, 36)).save(
		os.path.join(assets_dir, "shot_alpha.png"), format="PNG"
	)
	draw_gradient(640, 400, (190, 24, 93), (244, 114, 182)).save(
		os.path.join(assets_dir, "shot_beta.png"), format="PNG"
	)


def write_json(path: str, data: dict) -> None:
	with open(path, "w", encoding="utf-8") as f:
		json.dump(data, f, separators=(",", ":"))


def make_recordings_dir(rec_dir: str, assets_dir: str) -> None:
	os.makedirs(rec_dir, exist_ok=True)

	studio = os.path.join(rec_dir, "Studio Demo.cap")
	studio_shots = os.path.join(studio, "screenshots")
	os.makedirs(studio_shots, exist_ok=True)
	write_json(
		os.path.join(studio, "recording-meta.json"),
		{
			"pretty_name": "Studio Demo",
			"sharing": None,
			"segments": [
				{
					"display": {
						"path": "content/segments/segment-0/display.mp4",
						"fps": 30,
					}
				}
			],
		},
	)
	studio_thumb = os.path.join(studio_shots, "display.jpg")
	shutil.copyfile(os.path.join(assets_dir, "studio.jpg"), studio_thumb)
	for p in (studio_thumb, studio_shots, os.path.join(studio, "recording-meta.json"), studio):
		set_fixed_time(p, "202606151430")

	instant = os.path.join(rec_dir, "Instant Demo.cap")
	instant_shots = os.path.join(instant, "screenshots")
	os.makedirs(instant_shots, exist_ok=True)
	write_json(
		os.path.join(instant, "recording-meta.json"),
		{
			"pretty_name": "Instant Demo",
			"sharing": None,
			"fps": 30,
			"sample_rate": 48000,
		},
	)
	instant_thumb = os.path.join(instant_shots, "display.jpg")
	shutil.copyfile(os.path.join(assets_dir, "instant.jpg"), instant_thumb)
	for p in (instant_thumb, instant_shots, os.path.join(instant, "recording-meta.json"), instant):
		set_fixed_time(p, "202606151330")


def make_screenshots_dir(shots_dir: str, assets_dir: str) -> None:
	os.makedirs(shots_dir, exist_ok=True)
	specs = [
		("Shot Alpha", "shot_alpha.png", "202606151400"),
		("Shot Beta", "shot_beta.png", "202606151300"),
	]
	for name, src_name, stamp in specs:
		bundle = os.path.join(shots_dir, f"{name}.cap")
		os.makedirs(bundle, exist_ok=True)
		meta_path = os.path.join(bundle, "recording-meta.json")
		png_path = os.path.join(bundle, "original.png")
		write_json(meta_path, {"pretty_name": name, "sharing": None, "fps": 0})
		shutil.copyfile(os.path.join(assets_dir, src_name), png_path)
		for p in (png_path, meta_path, bundle):
			set_fixed_time(p, stamp)


def sha256_file(path: str) -> str:
	h = hashlib.sha256()
	with open(path, "rb") as f:
		for chunk in iter(lambda: f.read(65536), b""):
			h.update(chunk)
	return h.hexdigest()


def diff_pngs(base_path: str, head_path: str) -> None:
	img_a = Image.open(base_path).convert("RGBA")
	img_b = Image.open(head_path).convert("RGBA")
	sha_a = sha256_file(base_path)
	sha_b = sha256_file(head_path)
	if img_a.size != img_b.size:
		print(
			f"size_mismatch base={img_a.size[0]}x{img_a.size[1]} head={img_b.size[0]}x{img_b.size[1]} "
			f"diff_px=-1 diff_px_gt1=-1 max_diff=255 sha_base={sha_a[:16]} sha_head={sha_b[:16]}"
		)
		sys.exit(0)
	bytes_a = img_a.tobytes()
	bytes_b = img_b.tobytes()
	total = img_a.size[0] * img_a.size[1]
	diff_px = 0
	diff_gt1 = 0
	max_diff = 0
	if bytes_a != bytes_b:
		for idx in range(0, len(bytes_a), 4):
			d = max(
				abs(bytes_a[idx] - bytes_b[idx]),
				abs(bytes_a[idx + 1] - bytes_b[idx + 1]),
				abs(bytes_a[idx + 2] - bytes_b[idx + 2]),
				abs(bytes_a[idx + 3] - bytes_b[idx + 3]),
			)
			if d > 0:
				diff_px += 1
				if d > 1:
					diff_gt1 += 1
				if d > max_diff:
					max_diff = d
	print(
		f"size={img_a.size[0]}x{img_a.size[1]} total_px={total} diff_px={diff_px} "
		f"diff_px_gt1={diff_gt1} max_diff={max_diff} sha_base={sha_a[:16]} sha_head={sha_b[:16]}"
	)


def main() -> None:
	if len(sys.argv) < 2:
		sys.exit(64)
	cmd = sys.argv[1]
	if cmd == "make-assets" and len(sys.argv) == 3:
		make_assets(sys.argv[2])
	elif cmd == "make-recordings" and len(sys.argv) == 4:
		make_recordings_dir(sys.argv[2], sys.argv[3])
	elif cmd == "make-screenshots" and len(sys.argv) == 4:
		make_screenshots_dir(sys.argv[2], sys.argv[3])
	elif cmd == "diff-pngs" and len(sys.argv) == 4:
		diff_pngs(sys.argv[2], sys.argv[3])
	else:
		sys.exit(64)


if __name__ == "__main__":
	main()
