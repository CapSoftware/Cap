# Points a Cap profile a harness creates at a local server. Source this file,
# then call `cap_profile_guard <profile dir> [server url] || exit 1` right
# before starting Cap. It writes general_settings.serverUrl into
# <profile dir>/store (the file Cap reads; other keys are kept) and refuses
# when the store still has none.
#
# The URL is the argument when given, else CAP_HARNESS_SERVER_URL, else
# http://127.0.0.1:9, a port nothing listens on.
CAP_PROFILE_DEFAULT_SERVER_URL=http://127.0.0.1:9

# A Python that runs (Windows images can have a python3 that only opens the
# Store), or nothing.
cap_profile_python() {
  local py
  for py in python3 python; do
    if command -v "$py" >/dev/null 2>&1 && "$py" -c 'import json' >/dev/null 2>&1; then
      echo "$py"
      return 0
    fi
  done
  return 1
}

cap_profile_write() { # <profile dir> [server url]
  local dir=$1 url=${2:-${CAP_HARNESS_SERVER_URL:-$CAP_PROFILE_DEFAULT_SERVER_URL}} store py
  store=$dir/store
  mkdir -p "$dir" || return 1
  if py=$(cap_profile_python); then
    "$py" - "$store" "$url" <<'PY'
import json, os, sys
path, url = sys.argv[1], sys.argv[2]
text = ""
if os.path.exists(path):
    with open(path, encoding="utf-8") as f:
        text = f.read()
store = json.loads(text) if text.strip() else {}
if not isinstance(store, dict):
    sys.exit(f"cap-profile: {path} is not a JSON object")
general = store.setdefault("general_settings", {})
if not isinstance(general, dict):
    sys.exit(f"cap-profile: general_settings in {path} is not an object")
if general.get("serverUrl") == url:
    sys.exit(0)
general["serverUrl"] = url
# A Cap may already be running on this profile: replace the file whole.
tmp = f"{path}.cap-profile.tmp"
with open(tmp, "w", encoding="utf-8", newline="") as f:
    json.dump(store, f)
os.replace(tmp, path)
PY
  elif command -v jq >/dev/null 2>&1; then
    [[ -s $store ]] || printf '{}' >"$store"
    [[ $(jq -r '.general_settings.serverUrl // ""' "$store" 2>/dev/null) == "$url" ]] && return 0
    jq -c --arg url "$url" '.general_settings = ((.general_settings // {}) + {serverUrl: $url})' \
      "$store" >"$store.cap-profile.tmp" && mv "$store.cap-profile.tmp" "$store"
  else
    echo "cap-profile: needs python3, python or jq to write $store" >&2
    return 1
  fi
}

cap_profile_check() { # <profile dir>
  local store=$1/store url="" py
  if [[ -f $store ]]; then
    if py=$(cap_profile_python); then
      url=$("$py" - "$store" <<'PY'
import json, sys
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        url = json.load(f)["general_settings"]["serverUrl"]
except Exception:
    url = None
print(url.strip() if isinstance(url, str) else "")
PY
)
    elif command -v jq >/dev/null 2>&1; then
      url=$(jq -r '.general_settings.serverUrl // "" | strings | select(test("\\S"))' "$store" 2>/dev/null)
    fi
  fi
  if [[ -z $url ]]; then
    echo "cap-profile: refusing to launch Cap: $store has no general_settings.serverUrl" >&2
    return 1
  fi
  echo "cap-profile: serverUrl=$url in $store" >&2
}

cap_profile_guard() { # <profile dir> [server url]
  cap_profile_write "$@" && cap_profile_check "$1"
}
