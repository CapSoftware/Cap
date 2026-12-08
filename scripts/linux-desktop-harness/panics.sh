# shellcheck shell=bash
# Sourced. cap_panics <file>...: how many lines in these files say Cap
# panicked or crashed. Pass Cap's console logs and its crash record,
# <log dir>/cap-gpui.log.crashes. Missing files count as empty.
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
# to the crash record. The older desktop app wrote "cap_desktop_panic" and
# "panic location".
CAP_PANIC_PATTERN='panicked at|panic thread=|native crash:|cap_desktop_panic|panic location'

cap_panic_lines() {
  { cat -- "$@" 2>/dev/null || true; } |
    LC_ALL=C sed $'s/\e\\[[0-9;]*m//g' |
    LC_ALL=C grep -aE "$CAP_PANIC_PATTERN" || true
}

cap_panics() {
  local n
  n=$({ cat -- "$@" 2>/dev/null || true; } |
    LC_ALL=C sed $'s/\e\\[[0-9;]*m//g' |
    LC_ALL=C grep -acE "$CAP_PANIC_PATTERN" || true)
  echo "${n:-0}"
}

# cap_panic_check <file>...: fails, and prints what it found, when Cap
# panicked or crashed.
cap_panic_check() {
  local panics
  panics=$(cap_panics "$@")
  [[ $panics == 0 ]] && return 0
  echo "Cap panicked or crashed ($panics lines):" >&2
  cap_panic_lines "$@" | head -n 20 >&2
  return 1
}
