#!/usr/bin/env bash
set -euo pipefail

here=/harness
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
out="${HARNESS_OUT:-/out}"
eval "$(systemctl --user show-environment | grep -E '^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE)=' | sed 's/^/export /')"

shell_eval() {
	gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
		--method org.gnome.Shell.Eval "$1" 2>/dev/null
}

{
	echo "=== Cap.desktop ==="
	cat /usr/share/applications/Cap.desktop 2>&1 || true
	echo "=== Installed hicolor Cap icons ==="
	find /usr/share/icons/hicolor -name 'Cap.png' -type f | sort | xargs -r sha256sum
} | tee "$out/linux-installed-icons.txt"

shell_eval "Main.overview.show(); if (typeof Main.overview.showApps === 'function') { Main.overview.showApps(); } else if (Main.overview.dash && Main.overview.dash.showAppsButton) { Main.overview.dash.showAppsButton.checked = true; } 'ok';" > "$out/app-grid-open.log" 2>&1 || true
sleep 2.5

shell_eval "(() => {
  const Shell = imports.gi.Shell;
  const app = Shell.AppSystem.get_default().lookup_app('Cap.desktop');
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
  return JSON.stringify({ app_found: !!app, app_name: app ? app.get_name() : null, hits });
})()" > "$out/app-grid-hits.raw" 2>&1 || true
cat "$out/app-grid-hits.raw"

bash "$here/shot.sh" "$out/linux-app-grid.png" >/dev/null

python3 - "$out/app-grid-hits.raw" "$out/linux-app-grid.png" "$out/linux-app-grid-cap-zoom.png" <<'PY'
import json, re, sys
from PIL import Image

raw_path, shot_path, zoom_path = sys.argv[1], sys.argv[2], sys.argv[3]
raw = open(raw_path, encoding="utf-8", errors="replace").read()
img = Image.open(shot_path)
W, H = img.size

hits = []
m = re.search(r"\(true,\s*'(.+)'\)", raw, re.S)
if m:
    try:
        outer = json.loads(m.group(1))
        data = json.loads(outer) if isinstance(outer, str) else outer
        hits = data.get("hits") or []
    except Exception as exc:
        print("parse app-grid hits error:", exc)

best = None
for h in hits:
    if best is None or (h["w"] * h["h"]) > (best["w"] * best["h"]):
        best = h

if best:
    pad = 40
    x1 = max(0, best["x"] - pad)
    y1 = max(0, best["y"] - pad)
    x2 = min(W, best["x"] + best["w"] + pad)
    y2 = min(H, best["y"] + best["h"] + pad)
    crop = img.crop((x1, y1, x2, y2))
    print(f"app_grid_cap_hit={best} crop=({x1},{y1},{x2},{y2})")
else:
    crop = img.crop((0, int(H * 0.12), W, int(H * 0.85)))
    print("app_grid_cap_hit=fallback_grid_band")

zoom = crop.resize((crop.width * 2, crop.height * 2), Image.Resampling.NEAREST)
zoom.save(zoom_path)
PY

shell_eval "Main.overview.hide();" >/dev/null 2>&1 || true
sleep 1.0

coproc POINTER { python3 -u "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
read -r -t 10 ready <&"${POINTER[0]}" || true
echo "pointer_ready=${ready:-none}" >>"$out/actions.log"

cap_pid="$(bash "$here/launch-cap.sh" cap CAP_GPUI_PORTAL_APP_ID=0 CAP_GPUI_AUTO_RECORD=studio:900 CAP_GPUI_AUTO_OVERLAY=display)"
echo "cap_pid=$cap_pid"

cleanup() {
	kill "$cap_pid" 2>/dev/null || true
	sleep 0.5
	kill -9 "$cap_pid" 2>/dev/null || true
}
trap cleanup EXIT

icon_xy=""
for _ in $(seq 1 120); do
	if xy="$(python3 "$here/panel-locate.py" icon 2>/dev/null)" && [ -n "$xy" ]; then
		icon_xy="$xy"
		break
	fi
	sleep 0.5
done

echo "panel_icon_xy=${icon_xy:-missing}" | tee "$out/linux-gnome-summary.txt"
if [ -z "$icon_xy" ]; then
	echo "ERROR: AppIndicator icon never appeared in GNOME top panel" | tee -a "$out/linux-gnome-summary.txt"
	bash "$here/shot.sh" "$out/linux-tray-stop-full.png" >/dev/null || true
	tail -n 80 "$out/cap.log" || true
	exit 1
fi

sleep 1.5

python3 - "$out/linux-sni-check.txt" <<'PY'
import sys
from gi.repository import Gio, GLib

out_path = sys.argv[1]
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
reply = bus.call_sync(
    "org.kde.StatusNotifierWatcher",
    "/StatusNotifierWatcher",
    "org.freedesktop.DBus.Properties",
    "Get",
    GLib.Variant("(ss)", ("org.kde.StatusNotifierWatcher", "RegisteredStatusNotifierItems")),
    GLib.VariantType("(v)"),
    Gio.DBusCallFlags.NONE,
    3000,
)
items = list(reply.unpack()[0])
lines = [f"registered_items={items}"]
ok = False
for item in items:
    if "@" in item:
        dest, path = item.split("@", 1)
    else:
        dest, _, rest = item.partition("/")
        path = "/" + rest
    def get_prop(name):
        r = bus.call_sync(
            dest,
            path,
            "org.freedesktop.DBus.Properties",
            "Get",
            GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", name)),
            GLib.VariantType("(v)"),
            Gio.DBusCallFlags.NONE,
            3000,
        )
        return r.unpack()[0]
    sni_id = get_prop("Id")
    title = get_prop("Title")
    pixmaps = get_prop("IconPixmap")
    lines.append(f"item={dest}{path} id={sni_id} title={title} pixmap_count={len(pixmaps)}")
    if sni_id == "cap-recording-stop" and pixmaps:
        w, h, raw = pixmaps[0]
        raw_bytes = bytes(raw)
        non_zero = 0
        red_match = 0
        other_colors = set()
        for i in range(0, len(raw_bytes), 4):
            a, r, g, b = raw_bytes[i], raw_bytes[i + 1], raw_bytes[i + 2], raw_bytes[i + 3]
            if a > 0:
                non_zero += 1
                if (r, g, b) == (220, 38, 38):
                    red_match += 1
                else:
                    other_colors.add((r, g, b))
        lines.append(f"pixmap_size={w}x{h} non_transparent_px={non_zero} red_dc2626_px={red_match} other_rgb={sorted(other_colors)[:5]}")
        ok = (w == 32 and h == 32 and non_zero > 0 and non_zero == red_match)

lines.append(f"sni_red_recolor_verified={'PASS' if ok else 'FAIL'}")
text = "\n".join(lines) + "\n"
open(out_path, "w", encoding="utf-8").write(text)
print(text, end="")
sys.exit(0 if ok else 1)
PY

bash "$here/shot.sh" "$out/linux-tray-stop-full.png" >/dev/null

read -r ix iy <<<"$icon_xy"
python3 - "$out/linux-tray-stop-full.png" "$out/linux-tray-stop.png" "$out/linux-tray-stop-zoom.png" "$ix" "$iy" <<'PY'
import sys
from PIL import Image

full_path, bar_path, zoom_path, ix, iy = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
img = Image.open(full_path)
W, H = img.size

bar_x1 = max(0, min(ix - 260, W - 560))
bar_crop = img.crop((bar_x1, 0, W, min(H, 68)))
bar_crop.save(bar_path)

zx1 = max(0, ix - 40)
zy1 = max(0, iy - 22)
zx2 = min(W, ix + 40)
zy2 = min(H, iy + 22)
z_crop = img.crop((zx1, zy1, zx2, zy2))
z_crop.resize((z_crop.width * 6, z_crop.height * 6), Image.Resampling.NEAREST).save(zoom_path)
print(f"saved tray crops: bar=({bar_x1},0,{W},68) zoom=({zx1},{zy1},{zx2},{zy2})")
PY

echo "click-at $icon_xy" >&"${POINTER[1]}"
read -r -t 10 click_reply <&"${POINTER[0]}" || true
echo "tray_click_reply=${click_reply:-none}" >>"$out/actions.log"
sleep 0.8
bash "$here/shot.sh" "$out/linux-tray-stop-menu-full.png" >/dev/null || true
python3 - "$out/linux-tray-stop-menu-full.png" "$out/linux-tray-stop-menu.png" "$ix" <<'PY'
import os, sys
from PIL import Image

full_path, menu_path, ix = sys.argv[1], sys.argv[2], int(sys.argv[3])
if not os.path.exists(full_path):
    sys.exit(0)
img = Image.open(full_path)
W, H = img.size
x1 = max(0, min(ix - 280, W - 620))
img.crop((x1, 0, W, min(H, 260))).save(menu_path)
PY

echo "linux_gnome_icons=PASS" | tee -a "$out/linux-gnome-summary.txt"
