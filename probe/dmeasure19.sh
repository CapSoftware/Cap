# dmeasure18.sh <repo> <probe dir> <out dir> <label> <loops>
# The CI case "graded ratio 0.45 preserve_alpha false blur [0.004, 0.0]": plain vs full on b8h (9350df7fa6),
# b11h and b12h (703ec01152), plus the probe's whole plain-equality test repeated.
set -u
echo "HOST $4 cpu=$(sysctl -n machdep.cpu.brand_string) model=$(sysctl -n hw.model) $(system_profiler SPDisplaysDataType 2>/dev/null | grep -E 'Chipset Model|Metal' | tr -s ' ' | tr '\n' ' ')"
repo=$1 probe=$2 out=$3 label=$4 loops=$5
mkdir -p "$out"
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
full=crates/rendering/src/shaders/composite-video-frame.wgsl
plain=crates/rendering/src/shaders/composite-video-frame-plain.wgsl
git show HEAD:$full > "$out/orig-full.wgsl"
git show HEAD:$plain > "$out/orig-plain.wgsl"
cp "$probe/probe15.rs" crates/rendering/tests/downscale_filter.rs
export DYLD_FALLBACK_LIBRARY_PATH="$repo/target/native-deps/Spacedrive.framework/Versions/A/Libraries:$target/debug"
build() {
  cp "$2" "$full"; cp "$3" "$plain"
  rm -f "$target/debug/deps/probe-$1"
  if ! cargo test --locked -p cap-rendering --test downscale_filter --no-run > "$out/build-$1.log" 2>&1; then
    echo "BUILD $label $1 FAILED"; grep -A8 '^error' "$out/build-$1.log" | head -40; return 1
  fi
  echo "BUILD $label $1 ok"
  exe=$(grep -o 'deps[\\/]downscale_filter-[0-9a-f]*' "$out/build-$1.log" | tail -1 | tr '\\' /)
  cp "$target/debug/$exe" "$target/debug/deps/probe-$1"
}
pp="$probe/train-plain-partner.wgsl"
build b8h "$probe/b8h.wgsl" "$pp"
build b11h "$probe/b11h.wgsl" "$pp"
build b12h "$probe/b12h.wgsl" "$pp"
cp "$out/orig-full.wgsl" "$full"; cp "$out/orig-plain.wgsl" "$plain"
run() { "$target/debug/deps/probe-$1" "${@:2}"; }
for v in b8h b11h b12h; do
  PROBE_CASE_LOOP=200 run "$v" probe_case_loop --nocapture 2>&1 | grep '^CASE' | sed "s|^|$label $v |"
done
for v in b8h b11h b12h; do
  fails=0; mm=0
  for i in $(seq 1 "$loops"); do
    run "$v" plain_pipeline_draws_the_same_pixels_when_no_layer_filter_applies --nocapture > "$out/eq-$v.log" 2>&1 || fails=$((fails+1))
    c=$(grep -c "PROBE MISMATCH" "$out/eq-$v.log"); mm=$((mm+c))
    grep -h "PROBE MISMATCH" "$out/eq-$v.log" | head -2 | sed "s|^|$label $v run $i |"
  done
  echo "EQLOOP $label $v runs=$loops failed_runs=$fails mismatch_lines=$mm"
done
echo "MEASURE_DONE $label"
