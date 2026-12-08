#!/usr/bin/env python3
"""mkdeco.py SRC_CAP DST_CAP: a decorated copy of a 0.6.3 project (no zoom): gradient background, padding 10,
rounding 7.5 (0.6.3's Default preset values), shadow 50 with an advanced shadow. Same media, config edited only."""
import json, os, shutil, sys

src, dst = sys.argv[1], sys.argv[2]
shutil.rmtree(dst, ignore_errors=True)
shutil.copytree(src, dst)
p = os.path.join(dst, "project-config.json")
c = json.load(open(p))
bg = c.setdefault("background", {})
bg["source"] = {"type": "gradient", "from": [71, 133, 255], "to": [255, 71, 102], "angle": 135}
bg["padding"] = 10.0
bg["rounding"] = 7.5
bg["shadow"] = 50.0
bg["advancedShadow"] = {"size": 50.0, "opacity": 18.0, "blur": 50.0}
json.dump(c, open(p, "w"), indent=1)
print("decorated", dst, json.dumps(bg)[:300])
