#!/usr/bin/env bash
# Temporary: isolate which feature makes base and head export the reference fixture differently.
set -uo pipefail
OUT=$RUNNER_TEMP/diag; BINS=$RUNNER_TEMP/bins
FIX=$GITHUB_WORKSPACE/performance-fixtures/reference-recording.cap
mkdir -p "$OUT"
export LD_LIBRARY_PATH="$GITHUB_WORKSPACE/target/native-deps/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
chmod +x "$BINS"/cap-*/cap
variants="asis cursorblur0 nozoom nocamera"
for v in $variants; do
  for side in base head; do
    p=$OUT/$v-$side.cap; rm -rf "$p"; cp -R "$FIX" "$p"
    python3 - "$p/project-config.json" "$v" <<'PY'
import json, sys
path, v = sys.argv[1], sys.argv[2]
d = json.load(open(path))
if v == "cursorblur0":
    d["cursor"]["motionBlur"] = 0.0
elif v == "nozoom":
    d["timeline"]["zoomSegments"] = []
elif v == "nocamera":
    d["camera"]["hide"] = True
json.dump(d, open(path, "w"))
PY
    t0=$(date +%s.%N)
    timeout -k 10 900 "$BINS/cap-$side/cap" export "$p" -o "$OUT/$v-$side.mp4" > "$OUT/$v-$side.log" 2>&1
    rc=$?
    t1=$(date +%s.%N)
    ffmpeg -v error -i "$OUT/$v-$side.mp4" -map 0:v -f framemd5 - | grep -v '^#' | awk -F, '{print $NF}' | tr -d ' ' > "$OUT/$v-$side.fm"
    echo "$v $side rc=$rc secs=$(python3 -c "print(round($t1-$t0,2))") bytes=$(stat -c %s "$OUT/$v-$side.mp4") all=$(md5sum < "$OUT/$v-$side.fm" | cut -c1-12) frames=$(wc -l < "$OUT/$v-$side.fm")" | tee -a "$OUT/diag.txt"
    rm -rf "$p"
  done
  python3 - "$OUT/$v-base.fm" "$OUT/$v-head.fm" "$v" <<'PY' | tee -a "$OUT/diag.txt"
import sys
a = open(sys.argv[1]).read().split(); b = open(sys.argv[2]).read().split()
diff = [i for i in range(min(len(a), len(b))) if a[i] != b[i]]
ranges = []
for i in diff:
    if ranges and i == ranges[-1][1] + 1:
        ranges[-1][1] = i
    else:
        ranges.append([i, i])
fps = 60
print(f"DIFF {sys.argv[3]}: {len(diff)} of {min(len(a), len(b))} frames differ; ranges (s): " + ", ".join(f"{r[0]/fps:.2f}-{r[1]/fps:.2f}" for r in ranges[:25]) + (" ..." if len(ranges) > 25 else ""))
PY
  if [[ $v == asis ]]; then
    for side in base head; do ffmpeg -v error -ss 5 -i "$OUT/asis-$side.mp4" -frames:v 1 "$OUT/frame5-$side.png"; ffmpeg -v error -ss 25 -i "$OUT/asis-$side.mp4" -frames:v 1 "$OUT/frame25-$side.png"; done
    python3 - "$OUT" <<'PY' | tee -a "$OUT/diag.txt"
import subprocess, sys
o = sys.argv[1]
for t in ("5", "25"):
    r = subprocess.run(["ffmpeg", "-v", "error", "-i", f"{o}/frame{t}-base.png", "-i", f"{o}/frame{t}-head.png", "-lavfi", "psnr", "-f", "null", "-"], capture_output=True, text=True)
    s = subprocess.run(["ffmpeg", "-i", f"{o}/frame{t}-base.png", "-i", f"{o}/frame{t}-head.png", "-lavfi", "psnr", "-f", "null", "-"], capture_output=True, text=True)
    print(f"PSNR at {t}s: " + " ".join(l.split("PSNR")[-1].strip() for l in s.stderr.splitlines() if "PSNR" in l))
    b = subprocess.run(["ffmpeg", "-i", f"{o}/frame{t}-base.png", "-i", f"{o}/frame{t}-head.png", "-lavfi",
                        "[0:v]format=gbrp[a];[1:v]format=gbrp[b];[a][b]blend=all_mode=difference,format=gray,geq=lum='if(gt(lum(X\\,Y)\\,3)\\,255\\,0)',bbox=min_val=128",
                        "-f", "null", "-"], capture_output=True, text=True)
    print(f"DIFF BBOX at {t}s (pixels differing by >3): " + " | ".join(l.split("]")[-1].strip() for l in b.stderr.splitlines() if "x1:" in l)[:400])
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", f"{o}/frame{t}-base.png", "-i", f"{o}/frame{t}-head.png", "-lavfi",
                    "[0:v]format=gbrp[a];[1:v]format=gbrp[b];[a][b]blend=all_mode=difference,eq=contrast=8,scale=640:-2", f"{o}/diffmap{t}.png"])
PY
  fi
done
grep -h -m2 "composite pipelines\|layer filter" "$OUT"/asis-*.log | cut -c1-300 | tee -a "$OUT/diag.txt"
