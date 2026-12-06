# dmeasure17.sh <repo> <probe dir> <out dir> <label> <timing rounds> <loop minutes> <batch,reps> [only rows]
# Final head (A) against the shipping base and the return-free reference: identity, pixels vs the M4 pictures,
# (13,81), compile and interleaved timing.
set -u
repo=$1 probe=$2 out=$3 label=$4 rounds=$5 loop_min=$6 batch=$7 only=${8:-}
mkdir -p "$out"
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
full=crates/rendering/src/shaders/composite-video-frame.wgsl
plain=crates/rendering/src/shaders/composite-video-frame-plain.wgsl
git show HEAD:$full > "$out/orig-full.wgsl"
git show HEAD:$plain > "$out/orig-plain.wgsl"
cp "$probe/probe16.rs" crates/rendering/tests/downscale_filter.rs
ext=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) ext=".exe" ;; esac
py=$(command -v python3 || command -v python)
export DYLD_FALLBACK_LIBRARY_PATH="$repo/target/native-deps/Spacedrive.framework/Versions/A/Libraries:$target/debug"

build() { # build <variant> <full.wgsl> <plain.wgsl>
  cp "$2" "$full"
  cp "$3" "$plain"
  rm -f "$target/debug/deps/probe-$1$ext"
  if ! cargo test --locked -p cap-rendering --test downscale_filter --no-run > "$out/build-$1.log" 2>&1; then
    echo "BUILD $label $1 FAILED"
    grep -A8 '^error' "$out/build-$1.log" | head -40
    exit 1
  fi
  echo "BUILD $label $1 ok"
  exe=$(grep -o 'deps[\\/]downscale_filter-[0-9a-f]*' "$out/build-$1.log" | tail -1 | tr '\\' /)
  cp "$target/debug/$exe$ext" "$target/debug/deps/probe-$1$ext"
}
build base "$out/orig-full.wgsl" "$out/orig-plain.wgsl"
build a "$probe/a-full.wgsl" "$probe/a-plain.wgsl"
build reference "$probe/train-uniform.wgsl" "$out/orig-plain.wgsl"
cp "$out/orig-full.wgsl" "$full"
cp "$out/orig-plain.wgsl" "$plain"
echo "DXC $label: $(ls "$target/debug/dxcompiler.dll" "$target/debug/dxil.dll" 2>/dev/null | tr '\n' ' ')"

run() { "$target/debug/deps/probe-$1$ext" "${@:2}"; }
for v in base a reference; do
  mkdir -p "$out/dump-$v" "$out/padded-$v"
  PROBE_DUMP="$out/dump-$v" run "$v" plain_pipeline_draws --nocapture > "$out/dump-$v.log" 2>&1
  echo "DUMP $label $v exit=$? $(grep -h -o 'Downscale filter adapter: AdapterInfo { name: "[^"]*"' "$out/dump-$v.log" | head -1)"
  PROBE_DUMP_PADDED="$out/padded-$v" run "$v" probe_dump_padded --nocapture > "$out/padded-$v.log" 2>&1
  echo "PADDED $label $v exit=$?"
done
"$py" -I "$probe/compare.py" "$out/dump-base" "$out/dump-a" "$label base-vs-a"
"$py" -I "$probe/compare.py" "$out/padded-base" "$out/padded-a" "$label padded4 base-vs-a"
"$py" -I "$probe/compare.py" "$out/dump-a" "$out/dump-reference" "$label a-vs-reference"
"$py" -I "$probe/perdraw.py" "$out/padded-a" "$out/padded-reference" "$label a-vs-reference"
if [ -d "$probe/m4/padded-a" ]; then
  MSYS2_ARG_CONV_EXCL='*' "$py" -I "$probe/arbx.py" "$label" "$out/padded-a|$probe/m4/padded-a|a-vs-M4a" "$out/padded-base|$probe/m4/padded-base|base-vs-M4base" "$out/padded-reference|$probe/m4/padded-reference|reference-vs-M4reference"
fi
# The real plain == full comparison, no PROBE_DUMP: PROBE TOTAL must show checked>0, mismatches=0, dumped=0.
for v in a base; do
  for i in 1 2 3; do
    run "$v" plain_pipeline_draws_the_same_pixels_when_no_layer_filter_applies --nocapture 2>&1 | grep -E "PROBE PIXELS|PROBE TOTAL|test result" | sed "s|^|$label $v eq$i |"
  done
done
PROBE_REPEAT=300 run a probe_repeat --nocapture 2>&1 | grep '^REPEAT' | sed "s|^|$label a |"
for v in base a; do
  PROBE_COMPILE=5 run "$v" probe_compile --nocapture 2>&1 | grep '^COMPILE' | sed "s|^|$label $v |"
done
[ -n "$only" ] && export PROBE_ONLY="$only"
for r in $(seq 1 "$rounds"); do
  for v in base a; do
    PROBE_BATCH="$batch" run "$v" probe_batch --nocapture 2>&1 | grep '^TIMING' | sed "s|^|$label round=$r $v |"
  done
done
end=$(( $(date +%s) + loop_min * 60 ))
pass=0; fail=0
while [ "$(date +%s)" -lt "$end" ]; do
  if run a --nocapture > "$out/loop.log" 2>&1; then pass=$((pass+1)); else fail=$((fail+1)); grep -h 'PROBE SELF\|PROBE MISMATCH\|panicked' "$out/loop.log" | head -3; fi
done
[ "$loop_min" -gt 0 ] && echo "LOOP $label a whole test binary pass=$pass fail=$fail"
echo "MEASURE_DONE $label"
