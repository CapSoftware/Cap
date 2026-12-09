"""Points a Cap profile a harness creates at a local server (the Python twin
of scripts/lib/cap-profile.sh, kept here because the proof jobs check out
scripts/proof alone).

guard(profile) right before starting Cap writes general_settings.serverUrl
into <profile>/store (the file Cap reads; other keys are kept) and raises
SystemExit when the store still has none. The URL is the argument when
given, else CAP_HARNESS_SERVER_URL, else http://127.0.0.1:9, a port nothing
listens on.
"""

import json
import os
import sys
from pathlib import Path

DEFAULT_SERVER_URL = "http://127.0.0.1:9"


def write(profile, url=None):
    url = url or os.environ.get("CAP_HARNESS_SERVER_URL") or DEFAULT_SERVER_URL
    store_path = Path(profile) / "store"
    store_path.parent.mkdir(parents=True, exist_ok=True)
    text = store_path.read_text(encoding="utf-8") if store_path.exists() else ""
    store = json.loads(text) if text.strip() else {}
    if not isinstance(store, dict):
        raise SystemExit(f"cap-profile: {store_path} is not a JSON object")
    general = store.setdefault("general_settings", {})
    if not isinstance(general, dict):
        raise SystemExit(f"cap-profile: general_settings in {store_path} is not an object")
    if general.get("serverUrl") == url:
        return
    general["serverUrl"] = url
    # A Cap may already be running on this profile: replace the file whole.
    tmp = store_path.with_name(store_path.name + ".cap-profile.tmp")
    tmp.write_text(json.dumps(store), encoding="utf-8")
    os.replace(tmp, store_path)


def check(profile):
    store_path = Path(profile) / "store"
    try:
        url = json.loads(store_path.read_text(encoding="utf-8"))["general_settings"]["serverUrl"]
    except Exception:
        url = None
    if not isinstance(url, str) or not url.strip():
        raise SystemExit(f"cap-profile: refusing to launch Cap: {store_path} has no general_settings.serverUrl")
    print(f"cap-profile: serverUrl={url} in {store_path}", file=sys.stderr, flush=True)
    return url


def guard(profile, url=None):
    write(profile, url)
    return check(profile)
