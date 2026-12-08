#!/usr/bin/env bash
# Checks cap-profile.sh: the default server URL is written, the store's other
# keys are kept, an explicit URL (argument or CAP_HARNESS_SERVER_URL) wins,
# and a profile with no serverUrl is refused. run-desktop.sh runs it before
# each desktop. It needs bash and python3, python or jq.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=cap-profile.sh
source "$here/cap-profile.sh"
dir=$(mktemp -d)
trap 'rm -f "$dir"/*/store "$dir"/*/store.tmp; rmdir "$dir"/* "$dir" 2>/dev/null || true' EXIT
failed=0
fail() { echo "cap-profile-test: $*" >&2; failed=1; }
url_of() { # url_of <profile>: the stored serverUrl, or nothing
  python3 -c 'import json, sys; print(json.load(open(sys.argv[1])).get("general_settings", {}).get("serverUrl", ""))' "$1/store"
}

# A fresh profile gets the default.
cap_profile_guard "$dir/fresh" 2>/dev/null || fail "fresh: refused"
[[ $(url_of "$dir/fresh") == http://127.0.0.1:9 ]] || fail "fresh: got $(url_of "$dir/fresh")"

# Other keys stay as they were.
mkdir -p "$dir/keys"
printf '%s' '{"general_settings":{"hasCompletedOnboarding":true,"recordingCountdown":0},"hotkeys":{"hotkeys":{}}}' >"$dir/keys/store"
cap_profile_guard "$dir/keys" 2>/dev/null || fail "keys: refused"
python3 - "$dir/keys/store" <<'PY' || fail "keys: other keys changed"
import json, sys
store = json.load(open(sys.argv[1]))
assert store == {"general_settings": {"hasCompletedOnboarding": True, "recordingCountdown": 0,
                                      "serverUrl": "http://127.0.0.1:9"}, "hotkeys": {"hotkeys": {}}}, store
PY

# An explicit URL wins over the default, from the argument or the environment.
mkdir -p "$dir/stub"
printf '%s' '{"general_settings":{"serverUrl":"http://127.0.0.1:8899"}}' >"$dir/stub/store"
cap_profile_guard "$dir/stub" http://127.0.0.1:8899 2>/dev/null || fail "stub: refused"
[[ $(url_of "$dir/stub") == http://127.0.0.1:8899 ]] || fail "stub: got $(url_of "$dir/stub")"
CAP_HARNESS_SERVER_URL=http://127.0.0.1:7777 cap_profile_guard "$dir/env" 2>/dev/null || fail "env: refused"
[[ $(url_of "$dir/env") == http://127.0.0.1:7777 ]] || fail "env: got $(url_of "$dir/env")"

# A store with no serverUrl, or an empty one, is refused.
mkdir -p "$dir/none" "$dir/empty"
printf '%s' '{"general_settings":{"hasCompletedOnboarding":true}}' >"$dir/none/store"
printf '%s' '{"general_settings":{"serverUrl":"  "}}' >"$dir/empty/store"
for name in none empty missing; do
  if cap_profile_check "$dir/$name" 2>/dev/null; then fail "$name: not refused"; fi
done

if [[ $failed == 0 ]]; then echo "cap-profile-test: ok"; fi
exit $failed
