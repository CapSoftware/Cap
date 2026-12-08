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
#     With no terminal attached Cap moves its stderr into its log directory,
#     so this line is usually not in the console log at all.
# A fatal signal adds "native crash: ..." to the crash record. The older
# desktop app wrote "cap_desktop_panic" and "panic location".
cap_panics() {
  local n
  n=$({ cat -- "$@" 2>/dev/null || true; } |
    LC_ALL=C sed $'s/\e\\[[0-9;]*m//g' |
    LC_ALL=C grep -acE 'panicked at|panic thread=|native crash:|cap_desktop_panic|panic location' || true)
  echo "${n:-0}"
}
