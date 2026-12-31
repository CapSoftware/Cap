#!/usr/bin/env bash
# Checks cap_panics (panics.sh) against every form Cap writes a panic or a
# crash in, and that a step whose logs hold one cannot pass. run-desktop.sh
# runs it before each desktop, and the picker smoke and glass probe runs
# before they launch Cap on macOS, Linux and Windows. It needs only bash, sed
# and grep.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=panics.sh
source "$here/panics.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
failed=0
expect() { # expect <want> <name> <file>...
  local want=$1 name=$2 got
  shift 2
  got=$(cap_panics "$@")
  if [[ $got != "$want" ]]; then
    echo "panics-test: $name: counted $got, want $want" >&2
    failed=1
  fi
}

esc=$'\e'
printf '%s\n' "2026-12-08T17:18:50.224219Z  INFO cap_gpui: main window opened" \
  "2026-12-08T17:18:50.224219Z ERROR cap_gpui::crash_capture: the previous Cap session ended without a clean quit previous=pid=7 started=2026-12-08T17:18:33.586Z version=0.7.0" \
  >"$dir/clean.log"
printf '%s\n' "2026-12-08T17:18:51.000000Z ERROR cap_gpui::crash_capture: panic thread=main location=gpui_wgpu/src/wgpu_atlas.rs:108:36 message=texture must exist" \
  >"$dir/plain.log"
printf '%s\n' "${esc}[2m2026-12-08T17:18:51.000000Z${esc}[0m ${esc}[31mERROR${esc}[0m ${esc}[2mcap_gpui::crash_capture${esc}[0m${esc}[2m:${esc}[0m panic ${esc}[3mthread${esc}[0m${esc}[2m=${esc}[0mmain ${esc}[3mlocation${esc}[0m${esc}[2m=${esc}[0mx.rs:1:1" \
  >"$dir/coloured.log"
printf '%s\n' "2026-12-08T17:18:51.000Z panic thread=main at gpui_wgpu/src/wgpu_atlas.rs:108:36: texture must exist" \
  "   0: std::backtrace::Backtrace::force_capture" \
  "2026-12-08T17:19:02.000Z previous session ended without a clean quit: pid=7 started=2026-12-08T17:18:33.586Z version=0.7.0" \
  >"$dir/panic.crashes"
printf '%s\n' "2026-12-08T17:18:51.000Z previous session ended without a clean quit: pid=7 started=2026-12-08T17:18:33.586Z version=0.7.0" \
  >"$dir/clean.crashes"
printf '%s\n' "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000000 pid 7" >"$dir/native.crashes"
printf '%s\n' "thread 'main' panicked at gpui_wgpu/src/wgpu_atlas.rs:108:36:" "texture must exist" >"$dir/stderr"
printf '%s\n' "memory allocation of 34359738368 bytes failed" >"$dir/alloc.stderr"
printf '%s\n' "fatal runtime error: Rust cannot catch foreign exceptions" >"$dir/runtime.stderr"
# A log directory: a rotated crash record and the stderr file, both reached
# through the directory alone.
mkdir -p "$dir/logs-rotated" "$dir/logs-stderr" "$dir/logs-clean"
cp "$dir/clean.crashes" "$dir/logs-rotated/cap-gpui.log.crashes"
cp "$dir/panic.crashes" "$dir/logs-rotated/cap-gpui.log.crashes-previous"
cp "$dir/clean.crashes" "$dir/logs-stderr/cap-gpui.log.crashes"
cp "$dir/alloc.stderr" "$dir/logs-stderr/cap-gpui.log.stderr-previous"
cp "$dir/clean.crashes" "$dir/logs-clean/cap-gpui.log.crashes"
cp "$dir/clean.log" "$dir/logs-clean/cap-gpui.log.2026-12-08"
printf '%s\n' "MESA: warning: Driver does not support the 0xa7a0 PCI ID." >"$dir/logs-clean/cap-gpui.log.stderr"

expect 0 "a clean log and an unclean quit" "$dir/clean.log" "$dir/clean.crashes"
expect 0 "files that do not exist" "$dir/missing.log" "$dir/missing.crashes"
expect 1 "a panic in the log" "$dir/plain.log"
expect 1 "a panic in a coloured log" "$dir/coloured.log"
expect 1 "a panic in the crash record" "$dir/clean.log" "$dir/panic.crashes"
expect 1 "a native crash in the crash record" "$dir/native.crashes"
expect 1 "Rust's own panic line" "$dir/stderr"
expect 1 "a failed allocation on stderr" "$dir/alloc.stderr"
expect 1 "a fatal runtime error on stderr" "$dir/runtime.stderr"
expect 1 "a rotated crash record through its directory" "$dir/logs-rotated"
expect 1 "a stderr file through its directory" "$dir/logs-stderr"
expect 0 "a clean log directory" "$dir/logs-clean"
expect 0 "a directory with no logs" "$dir/missing-logs"
expect 3 "every form at once" "$dir/coloured.log" "$dir/panic.crashes" "$dir/stderr"

if ! cap_panic_check "$dir/clean.log" "$dir/clean.crashes" 2>/dev/null; then
  echo "panics-test: cap_panic_check failed a clean run" >&2
  failed=1
fi
if cap_panic_check "$dir/clean.log" "$dir/panic.crashes" 2>/dev/null; then
  echo "panics-test: cap_panic_check passed a run with a panic" >&2
  failed=1
fi

# A step whose crash record holds a panic must not write panics=0, which is
# what each workflow step and check-results.sh require.
mkdir -p "$dir/step/profile/logs"
cp "$dir/clean.log" "$dir/step/cap.log"
cp "$dir/panic.crashes" "$dir/step/profile/logs/cap-gpui.log.crashes"
printf '%s\n' attempt1_started=yes attempt1_finished=yes attempt1_restored=yes cap_alive=yes blocked=0 \
  restoration_unconfirmed=0 preflight_failed=0 pipeline_failed=0 \
  "panics=$(cap_panics "$dir/step"/*.log "$dir/step/profile/logs")" >"$dir/step/result.txt"
if grep -qx panics=0 "$dir/step/result.txt"; then
  echo "panics-test: a step with a panic in its crash record wrote panics=0" >&2
  failed=1
fi
if cap_panic_results_ok "$dir/step/result.txt" 2>/dev/null; then
  echo "panics-test: cap_panic_results_ok passed a step with a panic" >&2
  failed=1
fi
printf '%s\n' recorded=yes area_panics=0 panics=0 sweep_panics=0 "s5_second_picker_log=1 pickers opened, 0 panics" >"$dir/clean-result.txt"
if ! cap_panic_results_ok "$dir/clean-result.txt" 2>/dev/null; then
  echo "panics-test: cap_panic_results_ok failed a clean result" >&2
  failed=1
fi
printf '%s\n' recorded=yes panics=0 window_panics=2 >"$dir/x11-result.txt"
if cap_panic_results_ok "$dir/x11-result.txt" 2>/dev/null; then
  echo "panics-test: cap_panic_results_ok passed a nonzero <name>_panics" >&2
  failed=1
fi
if bash "$here/check-results.sh" "$dir/step" >/dev/null 2>&1; then
  echo "panics-test: check-results.sh passed a step with a panic" >&2
  failed=1
fi

((failed == 0)) && echo "panics-test: ok"
exit $failed
