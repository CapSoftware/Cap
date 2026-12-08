import json
import sys
from rapidocr_onnxruntime import RapidOCR

_OCR = None


def get_ocr():
	global _OCR
	if _OCR is None:
		_OCR = RapidOCR()
	return _OCR


def run_ocr(img_path: str):
	res, _ = get_ocr()(img_path)
	items = []
	for box, text, score in res or []:
		xs = [p[0] for p in box]
		ys = [p[1] for p in box]
		items.append({
			"text": text,
			"score": float(score),
			"x1": float(min(xs)),
			"y1": float(min(ys)),
			"x2": float(max(xs)),
			"y2": float(max(ys)),
			"cx": float((min(xs) + max(xs)) / 2.0),
			"cy": float((min(ys) + max(ys)) / 2.0),
		})
	return items


def main() -> None:
	cmd = sys.argv[1]
	img_path = sys.argv[2]
	items = run_ocr(img_path)
	if cmd == "dump":
		for it in items:
			print(it["text"])
		return
	if cmd == "find":
		needle = sys.argv[3].lower()
		for it in items:
			if needle in it["text"].lower():
				print(json.dumps(it))
				return
		sys.exit(1)
	sys.exit(2)


if __name__ == "__main__":
	main()
