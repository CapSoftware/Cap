#!/usr/bin/env bash
# tests.sh <target> <out dir> <ref:mode>...
#   mode full: the screenshot capture_history pinned filter
#   mode new: the three new tests only
set -uo pipefail
TARGET=$1; OUT=$2; shift 2
mkdir -p "$OUT"
NEW="padding_set_before_the_first_frame_keeps_the_mask an_alignment_set_before_the_first_frame_keeps_the_mask an_inset_set_before_the_first_frame_keeps_the_mask"
run() {
    if [[ "$RUNNER_OS" == "Linux" ]]; then
        xvfb-run -a --server-args="-screen 0 1920x1080x24 -noreset" "$@"
    else
        "$@"
    fi
}
for spec in "$@"; do
    ref=${spec%%:*}; mode=${spec##*:}
    git fetch --no-tags -q origin "$ref"
    git checkout -q --force FETCH_HEAD
    sha=$(git rev-parse --short=10 HEAD)
    name=$(echo "$ref" | tr '/' '_')
    log="$OUT/$name-$mode.log"
    node scripts/sync-desktop-versions.mjs > /dev/null
    if [[ "$mode" == full ]]; then
        filter="screenshot capture_history pinned"
    else
        filter="$NEW"
    fi
    echo "=== $ref $sha $mode" | tee "$log"
    run cargo +1.95.0 test --manifest-path apps/desktop-gpui/Cargo.toml --locked --target "$TARGET" --bin cap-gpui -- $filter >> "$log" 2>&1
    echo "exit $?" >> "$log"
    {
        echo "=== $ref $sha $mode"
        grep -E "^test result:|^test .*(FAILED|ok)$" "$log" | grep -E "test result|before_the_first_frame|FAILED" | head -40
        grep -E "panicked at|assertion|left:|right:" "$log" | head -30
        tail -n 1 "$log"
    } >> "$OUT/summary.txt"
    git checkout -q --force -
done
cat "$OUT/summary.txt"
