import json
import os
import shutil
import sys
from pathlib import Path


def main() -> None:
	if len(sys.argv) < 2:
		raise SystemExit("usage: seed_incomplete.py <recordings-dir> [bundle-name]")
	recordings_dir = Path(sys.argv[1])
	bundle_name = sys.argv[2] if len(sys.argv) > 2 else "incomplete-demo.cap"
	fixture_dir = Path(__file__).resolve().parent / "fixture"
	bundle = recordings_dir / bundle_name
	if bundle.exists():
		shutil.rmtree(bundle)
	display_dir = bundle / "content" / "display"
	display_dir.mkdir(parents=True, exist_ok=True)
	shutil.copyfile(fixture_dir / "init.mp4", display_dir / "init.mp4")
	shutil.copyfile(fixture_dir / "segment_001.m4s", display_dir / "segment_001.m4s")
	meta = {
		"pretty_name": "Cap 2026-12-08 at 10.00.00 AM",
		"sharing": None,
		"recording": True,
	}
	(bundle / "recording-meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
	print(str(bundle))


if __name__ == "__main__":
	main()
