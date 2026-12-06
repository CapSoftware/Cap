# dmeasure15.sh <repo> <probe dir> <out dir> <label> <timing rounds> <batch,reps>
# base, b8h, own-phase b9h, all-inside skip b10h (on b8h), both b11h, and the reference: pixels, identity,
# compile, (13,81), and interleaved timing of the five rows the editor named.
set -u
repo=$1 probe=$2 out=$3 label=$4 rounds=$5 batch=$6
mkdir -p "$out"
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
full=crates/rendering/src/shaders/composite-video-frame.wgsl
plain=crates/rendering/src/shaders/composite-video-frame-plain.wgsl
[ -f "$out/orig-full.wgsl" ] || cp "$full" "$out/orig-full.wgsl"
[ -f "$out/orig-plain.wgsl" ] || cp "$plain" "$out/orig-plain.wgsl"
cp "$probe/probe14.rs" crates/rendering/tests/downscale_filter.rs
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
    return 1
  fi
  echo "BUILD $label $1 ok"
  exe=$(grep -o 'deps[\\/]downscale_filter-[0-9a-f]*' "$out/build-$1.log" | tail -1 | tr '\\' /)
  cp "$target/debug/$exe$ext" "$target/debug/deps/probe-$1$ext"
}
pp="$probe/train-plain-partner.wgsl"
build base "$out/orig-full.wgsl" "$out/orig-plain.wgsl"
build b8h "$probe/train-b8h.wgsl" "$pp"
build b9h "$probe/train-b9h.wgsl" "$pp"
build b10h "$probe/train-b10h.wgsl" "$pp"
build b11h "$probe/train-b11h.wgsl" "$pp"
build reference "$probe/train-uniform.wgsl" "$out/orig-plain.wgsl"
cp "$out/orig-full.wgsl" "$full"
cp "$out/orig-plain.wgsl" "$plain"

run() { "$target/debug/deps/probe-$1$ext" "${@:2}"; }
V="base b8h b9h b10h b11h reference"
for v in $V; do
  [ -x "$target/debug/deps/probe-$v$ext" ] || { echo "SKIP $label $v (no build)"; continue; }
  mkdir -p "$out/dump-$v" "$out/padded-$v"
  PROBE_DUMP="$out/dump-$v" run "$v" plain_pipeline_draws --nocapture > "$out/dump-$v.log" 2>&1
  echo "DUMP $label $v exit=$? $(grep -h -o 'Downscale filter adapter: AdapterInfo { name: "[^"]*"' "$out/dump-$v.log" | head -1)"
  PROBE_DUMP_PADDED="$out/padded-$v" run "$v" probe_dump_padded --nocapture > "$out/padded-$v.log" 2>&1
done
# Byte identity: b10h must equal b8h, b11h must equal b9h; no-blur draws must equal base.
"$py" -I "$probe/compare.py" "$out/dump-b10h" "$out/dump-b8h" "$label b10h-vs-b8h"
"$py" -I "$probe/compare.py" "$out/padded-b10h" "$out/padded-b8h" "$label padded4 b10h-vs-b8h"
"$py" -I "$probe/compare.py" "$out/dump-b11h" "$out/dump-b9h" "$label b11h-vs-b9h"
"$py" -I "$probe/compare.py" "$out/padded-b11h" "$out/padded-b9h" "$label padded4 b11h-vs-b9h"
for v in b9h b10h; do
  "$py" -I "$probe/compare.py" "$out/dump-base" "$out/dump-$v" "$label base-vs-$v"
  "$py" -I "$probe/compare.py" "$out/dump-$v" "$out/dump-reference" "$label $v-vs-reference"
done
"$py" -I "$probe/perdraw.py" "$out/padded-b9h" "$out/padded-b8h" "$label b9h-vs-b8h"
"$py" -I "$probe/perdraw.py" "$out/padded-b9h" "$out/padded-reference" "$label b9h-vs-reference"

for v in b9h b10h; do
  PROBE_REPEAT=300 run "$v" probe_repeat --nocapture 2>&1 | grep '^REPEAT' | sed "s|^|$label $v |"
done
for v in base b8h b9h b10h b11h; do
  PROBE_COMPILE=5 run "$v" probe_compile --nocapture 2>&1 | grep '^COMPILE' | sed "s|^|$label $v |"
done
[ -n "${ALL_ROWS:-}" ] || export PROBE_ONLY=path_move_padded_4k,zoom_padded_4k,move_padded_4k,move_full_card_4k,still_full_card_4k
for r in $(seq 1 "$rounds"); do
  for v in base b8h b9h b10h b11h; do
    PROBE_BATCH="$batch" run "$v" probe_batch --nocapture 2>&1 | grep '^TIMING' | sed "s|^|$label round=$r $v |"
  done
done
echo "MEASURE_DONE $label"
