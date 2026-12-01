#!/usr/bin/env bash
# build-release.sh <target triple>: the release CLI, muxer and desktop app,
# exactly as the prebuilt binaries are made. Part of the build inputs
# (build-inputs.txt), so changing how binaries are built changes their key;
# the workflow around it can change without a rebuild.
set -euo pipefail
target=${1:?usage: build-release.sh <target triple>}
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

# The release profile the desktop release builds with, minus the line tables
# only Sentry symbolication reads.
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_PROFILE_RELEASE_STRIP=symbols
export RUST_TARGET_TRIPLE="$target"

node scripts/setup.js

start=$(date +%s)
./scripts/build-desktop-binaries.sh "$target"
cli=$(( $(date +%s) - start ))

start=$(date +%s)
./scripts/build-gpui-binary.sh release "$target"
app=$(( $(date +%s) - start ))

echo "CLI and muxer: ${cli} s, desktop app: ${app} s"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
	echo "CLI and muxer: ${cli} s, desktop app: ${app} s" >> "$GITHUB_STEP_SUMMARY"
fi
