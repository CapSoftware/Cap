#!/bin/bash
# run.sh <repo root> <out dir>: corpus -> shotenc (Cap's encoders + candidates) -> metrics report.
# Needs: cargo, python3 with Pillow, nasm + cmake (mozjpeg); optional libjxl tools on PATH or in
# $JXL_TOOLS (ssimulacra2, butteraugli_main). Runs on a Linux CI runner or any box; not the laptop.
set -euo pipefail
REPO=$(cd "$1" && pwd); OUT=$2; HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd)
python3 "$HERE/corpus.py" "$REPO" "$OUT/corpus" | tee "$OUT/corpus.txt"
cp "$REPO/apps/desktop-gpui/kernels/src/png.rs" "$HERE/shotenc/src/app_png.rs"
( cd "$HERE/shotenc" && cargo build --release 2>&1 | tail -3 )
"$HERE/shotenc/target/release/shotenc" "$OUT/corpus" "$OUT/enc" > "$OUT/results.jsonl"
python3 "$HERE/metrics.py" "$OUT/corpus" "$OUT/enc" "$OUT/results.jsonl" ${JXL_TOOLS:+--tools "$JXL_TOOLS"} | tee "$OUT/quality.md"
