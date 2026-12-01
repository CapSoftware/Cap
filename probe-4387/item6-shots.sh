#!/bin/bash
# item6-shots.sh <bins dir> <out dir>: macOS shots of the main window and the
# Notes window, base and head, light and dark. Every launch gets a scratch
# profile; the Notes window is opened on the app's dev seed (synthetic docs).
set -u
BINS=$1; OUT=$2
mkdir -p "$OUT"
ts() { date -u +%H:%M:%S; }
WINS=$OUT/wins
swiftc -O -o "$WINS" "$(dirname "$0")/wins.swift" || { echo "wins build failed"; exit 1; }

shoot() { # variant theme scenario secs env...
  local v=$1 theme=$2 sc=$3 secs=$4; shift 4
  local R=$OUT/$v-$sc-$theme
  rm -rf "$R"; mkdir -p "$R/profile/logs" "$R/rec"
  printf '{"general_settings":{"theme":"%s","hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}' "$theme" > "$R/store.json"
  env CAP_GPUI_APP_DATA_DIR="$R/profile" CAP_GPUI_LOG_DIR="$R/profile/logs" CAP_GPUI_RECORDINGS_DIR="$R/rec" \
    CAP_GPUI_TAURI_STORE="$R/store.json" CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en RUST_LOG=warn,cap_gpui=info \
    "$@" "$BINS/$v/cap-gpui" > "$R/app.log" 2>&1 &
  local pid=$!
  echo $pid > "$R/app.pid"
  sleep "$secs"
  "$WINS" "$pid" | awk '$2==0 && $5>=200' | sort -k5,5nr > "$R/wins.txt"
  local n=0
  while read -r id layer x y w h rest; do
    n=$((n + 1))
    screencapture -x -o -l "$id" "$R/win$n-${w}x${h}.png"
  done < "$R/wins.txt"
  screencapture -x "$R/screen.png"
  kill "$pid" 2>/dev/null; sleep 2; kill -9 "$pid" 2>/dev/null
  local panics errors
  panics=$(cat "$R/app.log" "$R"/profile/logs/* 2>/dev/null | grep -c -i panicked)
  errors=$(cat "$R/app.log" "$R"/profile/logs/* 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep -c ' ERROR ')
  echo "[$(ts)] $v $sc $theme: windows $(wc -l < "$R/wins.txt" | tr -d ' ') ($(awk '{printf "%sx%s ", $5, $6}' "$R/wins.txt")) panics=$panics errors=$errors"
}

for theme in light dark; do
  for v in base head; do
    shoot "$v" "$theme" main 14
    shoot "$v" "$theme" notes 18 CAP_GPUI_DOCS_SEED=8 CAP_GPUI_DOCS_OPEN=1
  done
done
python3 - "$OUT" <<'EOF'
import sys, glob, os, json
import numpy as np
from PIL import Image
out = sys.argv[1]
rows = []
for sc in ("main", "notes"):
    for theme in ("light", "dark"):
        def biggest(v):
            files = sorted(glob.glob(f"{out}/{v}-{sc}-{theme}/win*.png"))
            return files
        b, h = biggest("base"), biggest("head")
        for i in range(max(len(b), len(h))):
            fb = b[i] if i < len(b) else None
            fh = h[i] if i < len(h) else None
            row = {"scenario": sc, "theme": theme, "window": i + 1,
                   "base": os.path.basename(fb) if fb else None, "head": os.path.basename(fh) if fh else None}
            if fb and fh:
                ib, ih = Image.open(fb).convert("RGB"), Image.open(fh).convert("RGB")
                row["size_base"], row["size_head"] = ib.size, ih.size
                if ib.size == ih.size:
                    d = np.abs(np.asarray(ib, np.int16) - np.asarray(ih, np.int16)).max(axis=2)
                    m = d > 12
                    row["pixels_changed_gt12"] = int(m.sum())
                    row["share_changed"] = round(float(m.mean()), 4)
                    ys, xs = np.nonzero(m)
                    row["bbox"] = [int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max())] if len(xs) else None
                w = ib.width + ih.width
                hh = max(ib.height, ih.height)
                side = Image.new("RGB", (w + 20, hh), (128, 128, 128))
                side.paste(ib, (0, 0)); side.paste(ih, (ib.width + 20, 0))
                side.thumbnail((2000, 1400))
                side.save(f"{out}/side-{sc}-{theme}-w{i+1}.png")
            rows.append(row)
json.dump(rows, open(f"{out}/compare.json", "w"), indent=1)
for r in rows:
    print(r)
EOF
echo "[$(ts)] shots done"
