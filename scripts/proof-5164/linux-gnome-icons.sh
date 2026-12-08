#!/usr/bin/env bash
set -euo pipefail

here=/harness
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
out="${HARNESS_OUT:-/out}"
eval "$(systemctl --user show-environment | grep -E '^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE)=' | sed 's/^/export /')"

shell_eval() {
	gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell 		--method org.gnome.Shell.Eval "$1" 2>/dev/null
}

gtk-update-icon-cache -f /usr/share/icons/hicolor >/dev/null 2>&1 || true

shell_eval "Main.overview.show(); 'overview';" > "$out/app-grid-open.log" 2>&1 || true
sleep 1.5
shell_eval "(() => {
  const ov = Main.overview;
  if (ov._overview && ov._overview.controls && ov._overview.controls._appDisplay) {
    ov._overview.controls._toggleAppsPage();
    return 'toggleAppsPage';
  }
  if (ov.dash && ov.dash.showAppsButton) {
    ov.dash.showAppsButton.checked = true;
    return 'dash.showAppsButton';
  }
  return 'none';
})()" >> "$out/app-grid-open.log" 2>&1 || true
sleep 2.5

# Fallback: click the 9-dot Show Apps button at bottom-left if app grid still has no Cap hit
shell_eval "(() => {
  const hits = [];
  function walk(actor) {
    if (!actor || !actor.visible) return;
    try {
      const id = actor.app && typeof actor.app.get_id === 'function' ? actor.app.get_id() : null;
      if (id === 'Cap.desktop') {
        const [x, y] = actor.get_transformed_position();
        const [w, h] = actor.get_transformed_size();
        if (w > 16 && h > 16) hits.push({ cls: actor.constructor.name, x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) });
      }
    } catch (e) {}
    const children = typeof actor.get_children === 'function' ? actor.get_children() : [];
    for (const c of children) walk(c);
  }
  walk(global.stage);
  return JSON.stringify({ hits });
})()" > "$out/app-grid-hits.raw" 2>&1 || true

if ! grep -q "Cap.desktop\|"w":" "$out/app-grid-hits.raw"; then
  coproc POINTER { python3 -u "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
  read -r -t 10 ready <&"${POINTER[0]}" || true
  printf 'move 18 1055
click
' >&"${POINTER[1]}" || true
  sleep 2.5
  shell_eval "(() => {
    const hits = [];
    function walk(actor) {
      if (!actor || !actor.visible) return;
      try {
        const id = actor.app && typeof actor.app.get_id === 'function' ? actor.app.get_id() : null;
        if (id === 'Cap.desktop') {
          const [x, y] = actor.get_transformed_position();
          const [w, h] = actor.get_transformed_size();
          if (w > 16 && h > 16) hits.push({ cls: actor.constructor.name, x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) });
        }
      } catch (e) {}
      const children = typeof actor.get_children === 'function' ? actor.get_children() : [];
      for (const c of children) walk(c);
    }
    walk(global.stage);
    return JSON.stringify({ hits });
  })()" > "$out/app-grid-hits.raw" 2>&1 || true
fi

cat "$out/app-grid-open.log"
cat "$out/app-grid-hits.raw"
bash "$here/shot.sh" "$out/linux-app-grid.png" >/dev/null

python3 - "$out/app-grid-hits.raw" "$out/linux-app-grid.png" "$out/linux-app-grid-cap-zoom.png" <<'PY'
import json, re, sys
from PIL import Image
raw = open(sys.argv[1], encoding="utf-8", errors="replace").read()
img = Image.open(sys.argv[2])
W, H = img.size
hits = []
m = re.search(r"\(true,\s*'(.+)'\)", raw, re.S)
if m:
    try:
        outer = json.loads(m.group(1))
        data = json.loads(outer) if isinstance(outer, str) else outer
        hits = data.get("hits") or []
    except Exception:
        pass
best = max(hits, key=lambda h: h["w"] * h["h"]) if hits else None
if best:
    pad = 40
    crop = img.crop((max(0, best["x"] - pad), max(0, best["y"] - pad), min(W, best["x"] + best["w"] + pad), min(H, best["y"] + best["h"] + pad)))
    print(f"app_grid_cap_hit={best}")
else:
    crop = img.crop((int(W * 0.1), int(H * 0.12), int(W * 0.9), int(H * 0.88)))
    print("app_grid_cap_hit=fallback")
crop.resize((crop.width * 2, crop.height * 2), Image.Resampling.NEAREST).save(sys.argv[3])
PY
