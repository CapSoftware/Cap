#!/bin/bash
# item7-perf.sh <base_sha>: scripts/verify perf A/B on one runner, base vs
# head 8 pairs and head vs head (A/A) 8 pairs, groups playback and export.
set -u
BASE=${1:?base}
R=$GITHUB_WORKSPACE
OUT=$RUNNER_TEMP/i7; mkdir -p "$OUT"
ts() { date -u +%H:%M:%S; }
cd "$R" || exit 1
git fetch -q origin "$BASE"
W=$RUNNER_TEMP/w-base
git worktree add -q --detach "$W" "$BASE" || exit 1
ln -sfn "$R/target" "$W/target"
mkdir -p "$W/.cargo" && cp "$R/.cargo/config.toml" "$W/.cargo/config.toml"
P=$RUNNER_TEMP/perf; mkdir -p "$P"
python3 scripts/verify/perf-build.py . "$P/head" > "$OUT/build-head.log" 2>&1 || { tail -30 "$OUT/build-head.log"; exit 1; }
echo "[$(ts)] built head $(git rev-parse --short HEAD)"
python3 scripts/verify/perf-build.py "$W" "$P/base" > "$OUT/build-base.log" 2>&1 || { tail -30 "$OUT/build-base.log"; exit 1; }
echo "[$(ts)] built base $(git -C "$W" rev-parse --short HEAD)"
sysctl -n machdep.cpu.brand_string hw.ncpu
for g in ${GROUP:-playback export}; do
  python3 scripts/verify/perf-ab.py --base "$P/base/binaries.json" --head "$P/head/binaries.json" \
    --fixtures "$P/fixtures" --out "$P/runs-ab-$g" --group $g --pairs 8 --summary "$OUT/ab-$g.md" > "$OUT/ab-$g.log" 2>&1
  echo "[$(ts)] A/B $g exit $?"; cat "$OUT/ab-$g.md"
  python3 scripts/verify/perf-ab.py --base "$P/head/binaries.json" --head "$P/head/binaries.json" \
    --fixtures "$P/fixtures" --out "$P/runs-aa-$g" --group $g --pairs 8 --summary "$OUT/aa-$g.md" > "$OUT/aa-$g.log" 2>&1
  echo "[$(ts)] A/A $g exit $?"; cat "$OUT/aa-$g.md"
done
cp -R "$P"/runs-* "$OUT/" 2>/dev/null || true
echo "[$(ts)] finished"
