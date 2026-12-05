# dmeasure4.sh <repo> <probe dir> <out dir> <label> <timing rounds> <loop minutes> <batch,reps>
# The shipping head, form C (returns deferred only near the card) and the deferred-returns
# reference, built once each and measured on this machine.
set -u
repo=$1 probe=$2 out=$3 label=$4 rounds=$5 loop_min=$6 batch=$7
mkdir -p "$out"
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
full=crates/rendering/src/shaders/composite-video-frame.wgsl
plain=crates/rendering/src/shaders/composite-video-frame-plain.wgsl
cp "$full" "$out/orig-full.wgsl"
cp "$plain" "$out/orig-plain.wgsl"
cp "$probe/probe12.rs" crates/rendering/tests/downscale_filter.rs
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
build b2h "$probe/train-b2h.wgsl" "$probe/train-plain-partner.wgsl"
build b6h "$probe/train-b6h.wgsl" "$probe/train-plain-partner.wgsl"
build reference "$probe/train-uniform.wgsl" "$out/orig-plain.wgsl"
cp "$out/orig-full.wgsl" "$full"
cp "$out/orig-plain.wgsl" "$plain"
echo "DXC $label: $(ls "$target/debug/dxcompiler.dll" "$target/debug/dxil.dll" 2>/dev/null | tr '\n' ' ')"

run() { "$target/debug/deps/probe-$1$ext" "${@:2}"; }

for v in base b2h b6h reference; do
  mkdir -p "$out/dump-$v" "$out/padded-$v"
  PROBE_DUMP="$out/dump-$v" run "$v" plain_pipeline_draws --nocapture > "$out/dump-$v.log" 2>&1
  echo "DUMP $label $v exit=$? $(grep -h -o 'Downscale filter adapter: AdapterInfo { name: "[^"]*"' "$out/dump-$v.log" | head -1)"
  PROBE_DUMP_PADDED="$out/padded-$v" run "$v" probe_dump_padded --nocapture > "$out/padded-$v.log" 2>&1
  echo "PADDED $label $v exit=$?"
done
for v in b2h b6h; do
  "$py" -I "$probe/compare.py" "$out/dump-$v" "$out/dump-reference" "$label $v-vs-reference"
  "$py" -I "$probe/compare.py" "$out/dump-base" "$out/dump-$v" "$label base-vs-$v"
  "$py" -I "$probe/compare.py" "$out/padded-$v" "$out/padded-reference" "$label padded4 $v-vs-reference"
  "$py" -I "$probe/compare.py" "$out/padded-base" "$out/padded-$v" "$label padded4 base-vs-$v"
done
"$py" -I "$probe/compare.py" "$out/dump-b6h" "$out/dump-b2h" "$label b6h-vs-b2h"
"$py" -I "$probe/compare.py" "$out/padded-b6h" "$out/padded-b2h" "$label padded4 b6h-vs-b2h"
"$py" -I "$probe/compare.py" "$out/dump-base" "$out/dump-reference" "$label base-vs-reference"
"$py" -I "$probe/compare.py" "$out/padded-base" "$out/padded-reference" "$label padded4 base-vs-reference"

for v in b6h; do
  PROBE_REPEAT=300 run "$v" probe_repeat --nocapture 2>&1 | grep '^REPEAT' | sed "s|^|$label $v |"
done

for v in base b2h b6h; do
  PROBE_COMPILE=5 run "$v" probe_compile --nocapture 2>&1 | grep '^COMPILE' | sed "s|^|$label $v |"
done

for r in $(seq 1 "$rounds"); do
  for v in base b2h b6h; do
    PROBE_BATCH="$batch" run "$v" probe_batch --nocapture 2>&1 | grep '^TIMING' | sed "s|^|$label round=$r $v |"
  done
done

end=$(( $(date +%s) + loop_min * 60 ))
pass=0; fail=0
while [ "$(date +%s)" -lt "$end" ]; do
  if run b6h --nocapture > "$out/loop.log" 2>&1; then pass=$((pass+1)); else fail=$((fail+1)); grep -h 'PROBE SELF\|PROBE MISMATCH\|panicked' "$out/loop.log" | head -3; fi
done
[ "$loop_min" -gt 0 ] && echo "LOOP $label b6h whole test binary pass=$pass fail=$fail"
echo "MEASURE_DONE $label"
