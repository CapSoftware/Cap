# warb2.sh <repo> <probe dir> <out dir> <label>: WARP reference and B2 against the M4 picture.
set -u
repo=$1 probe=$2 out=$3 label=$4
mkdir -p "$out"
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
full=crates/rendering/src/shaders/composite-video-frame.wgsl
plain=crates/rendering/src/shaders/composite-video-frame-plain.wgsl
cp "$full" "$out/orig-full.wgsl"; cp "$plain" "$out/orig-plain.wgsl"
cp "$probe/probe11.rs" crates/rendering/tests/downscale_filter.rs
py=$(command -v python3 || command -v python)
ext=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) ext=".exe" ;; esac
"$py" -I -c "import sys,tarfile; tarfile.open(sys.argv[1]).extractall(sys.argv[2])" "$probe/m4pic.tgz" "$out"
ls "$out/m4pic/reference/index.txt" || { echo "M4 picture missing"; exit 1; }
build() {
  cp "$2" "$full"; cp "$3" "$plain"
  rm -f "$target/debug/deps/probe-$1$ext"
  if ! cargo test --locked -p cap-rendering --test downscale_filter --no-run > "$out/build-$1.log" 2>&1; then
    echo "BUILD $label $1 FAILED"; grep -A8 '^error' "$out/build-$1.log" | head -30; exit 1
  fi
  exe=$(grep -o 'deps[\\/]downscale_filter-[0-9a-f]*' "$out/build-$1.log" | tail -1 | tr '\\' /)
  cp "$target/debug/$exe$ext" "$target/debug/deps/probe-$1$ext"
  echo "BUILD $label $1 ok"
}
build reference "$probe/train-uniform.wgsl" "$out/orig-plain.wgsl"
build partner "$probe/train-partner2.wgsl" "$probe/train-plain-partner.wgsl"
cp "$out/orig-full.wgsl" "$full"; cp "$out/orig-plain.wgsl" "$plain"
for v in reference partner; do
  mkdir -p "$out/dump-$v" "$out/padded-$v"
  PROBE_DUMP="$out/dump-$v" "$target/debug/deps/probe-$v$ext" plain_pipeline_draws --nocapture > "$out/dump-$v.log" 2>&1
  PROBE_DUMP_PADDED="$out/padded-$v" "$target/debug/deps/probe-$v$ext" probe_dump_padded --nocapture > "$out/padded-$v.log" 2>&1
  "$py" -I "$probe/pickall.py" "$out/dump-$v" "$out/padded-$v" "$out/pick-$v"
done
"$py" -I "$probe/arb2.py" "$out/pick-reference" "$out/pick-partner" "$out/m4pic/reference" "$out/crops" "$label"
echo "WARB2_DONE $label"
