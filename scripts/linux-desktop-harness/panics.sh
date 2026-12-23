# shellcheck shell=bash
# Sourced. cap_panics <file or log dir>...: how many lines say Cap panicked or
# crashed. Pass Cap's console logs and its log directory (CAP_GPUI_LOG_DIR); a
# directory stands for its crash records (cap-gpui.log.crashes*, rotated past
# 512 KB) and its stderr files (cap-gpui.log.stderr*). Missing paths count as
# empty.
#
# Cap reports a panic in three places, and a harness sees only some of them:
#   - the crash record, written first and kept across launches:
#       "<time> panic thread=<name> at <file:line:col>: <message>"
#   - its log, which may be coloured:
#       "ERROR cap_gpui::crash_capture: panic thread=<name> location=..."
#   - stderr, as Rust prints it: "thread '<name>' panicked at <file:line:col>"
#     With no terminal attached Cap moves its stderr into its log directory
#     (on Linux, macOS and Windows), so this line is usually not in the
#     console log at all.
# A fatal signal or an unhandled Windows exception adds "native crash: ..."
# to the crash record. An abort that no handler sees (a failed allocation, a
# fatal runtime error) reaches only stderr. The older desktop app wrote
# "cap_desktop_panic" and "panic location".
CAP_PANIC_PATTERN='panicked at|panic thread=|native crash:|memory allocation of|fatal runtime error|cap_desktop_panic|panic location'

# Sets CAP_PANIC_FILES to the files behind the given paths.
cap_panic_files() {
  local path file
  CAP_PANIC_FILES=()
  for path in "$@"; do
    if [[ -d $path ]]; then
      for file in "$path"/cap-gpui.log.crashes* "$path"/cap-gpui.log.stderr*; do
        [[ -f $file ]] && CAP_PANIC_FILES+=("$file")
      done
    else
      CAP_PANIC_FILES+=("$path")
    fi
  done
}

cap_panic_lines() {
  cap_panic_files "$@"
  { cat -- ${CAP_PANIC_FILES[@]+"${CAP_PANIC_FILES[@]}"} </dev/null 2>/dev/null || true; } |
    LC_ALL=C sed $'s/\e\\[[0-9;]*m//g' |
    LC_ALL=C grep -aE "$CAP_PANIC_PATTERN" || true
}

cap_panics() {
  local n
  n=$(cap_panic_lines "$@" | wc -l | tr -d ' ')
  echo "${n:-0}"
}

# cap_panic_check <file or log dir>...: fails, and prints what it found, when
# Cap panicked or crashed.
cap_panic_check() {
  local panics
  panics=$(cap_panics "$@")
  [[ $panics == 0 ]] && return 0
  echo "Cap panicked or crashed ($panics lines):" >&2
  cap_panic_lines "$@" | head -n 20 >&2
  return 1
}

# cap_panic_results_ok <result.txt>: fails, and prints the lines, when any
# panics count a scenario wrote (panics=, <name>_panics=) is not 0.
cap_panic_results_ok() {
  local bad
  bad=$(LC_ALL=C grep -aE '^([a-z0-9_]+_)?panics=' "$1" 2>/dev/null | LC_ALL=C grep -avE '=0$' || true)
  [[ -z $bad ]] && return 0
  echo "Cap panicked or crashed: $(tr '\n' ' ' <<<"$bad")" >&2
  return 1
}
