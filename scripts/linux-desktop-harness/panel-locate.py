#!/usr/bin/env python3
"""Print the screen centre of Cap's icon in GNOME's top bar ("icon"), or of
the entry in the menu it opened that matches a regex ("entry <regex>"), for
mutter-pointer.py to click. Needs GNOME_UNSAFE=1.

The icon is the recording Stop control: the "cap-recording-stop" item when
it is there, otherwise Cap's own item (Id "cap"). Any other item comes last.
An entry is matched by its label; a menu with a single entry (the Stop
item's) gives that entry in any language.
"""
import json
import os
import sys
import time

from gi.repository import Gio, GLib

CENTRE = (
    "const [x, y] = actor.get_transformed_position(); const [w, h] = actor.get_transformed_size();"
    " return JSON.stringify([x + w / 2, y + h / 2]);"
)
FALLBACK_CENTRE = CENTRE.replace("[x + w / 2, y + h / 2]", "[x + w / 2, y + h / 2, fallback]")


def shell_eval(bus, body):
    ok, result = bus.call_sync(
        "org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval",
        GLib.Variant("(s)", ("(() => { %s })()" % body,)), GLib.VariantType("(bs)"),
        Gio.DBusCallFlags.NONE, 5000,
    ).unpack()
    return json.loads(result) if ok and result else ""


def item_id(bus, key):
    # AppIndicator names each indicator "appindicator-<bus name>@<object path>".
    dest, _, path = key[len("appindicator-"):].partition("@")
    try:
        reply = bus.call_sync(
            dest, path or "/StatusNotifierItem", "org.freedesktop.DBus.Properties", "Get",
            GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", "Id")),
            GLib.VariantType("(v)"), Gio.DBusCallFlags.NONE, 2000,
        )
    except GLib.Error:
        return None
    return reply.unpack()[0]


def control_key(bus):
    # An icon whose item just left the bus stays in the panel for a moment,
    # and removing it moves the icons beside it. Wait (up to 3 s) for the
    # panel to hold only live items, so the position printed stays put.
    ids = {}
    for _ in range(12):
        keys = shell_eval(
            bus,
            "return JSON.stringify(Object.keys(Main.panel.statusArea).filter(key => key.startsWith('appindicator')));",
        )
        ids = {key: item_id(bus, key) for key in json.loads(keys or "[]")}
        if all(ident is not None for ident in ids.values()):
            break
        time.sleep(0.25)
    rank = {"cap-recording-stop": 0, "cap": 1}
    live = [key for key, ident in ids.items() if ident is not None]
    if not live:
        return None
    return min(live, key=lambda key: rank.get(ids[key], 2))


def main() -> int:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    key = control_key(bus)
    if key is None:
        return 1
    find = "const entry = [%s, Main.panel.statusArea[%s]]; if (!entry[1]) return '';" % (
        json.dumps(key), json.dumps(key))
    if sys.argv[1] == "icon":
        body = find + " const actor = entry[1]; " + CENTRE
    else:
        body = (
            find + " const re = new RegExp(%s);"
            " const items = entry[1].menu._getMenuItems().filter(item => item.visible && item.label);"
            # The Stop item's menu has one entry; take it whatever language
            # its label is in.
            " const matched = items.find(item => re.test(item.label.text ?? ''));"
            " const item = matched ?? (items.length === 1 ? items[0] : undefined);"
            " if (!item || !entry[1].menu.isOpen) return ''; const actor = item;"
            " const fallback = !matched;"
            % json.dumps(sys.argv[2]) + FALLBACK_CENTRE
        )
    found = shell_eval(bus, body)
    if not found:
        return 1
    x, y, *fallback = json.loads(found)
    if fallback and fallback[0]:
        note = f"panel-locate: no entry matched /{sys.argv[2]}/, using the menu's only entry"
        print(note, file=sys.stderr)
        out = os.environ.get("HARNESS_OUT")
        if out:
            with open(os.path.join(out, "actions.log"), "a") as log:
                print(note, file=log)
    print(f"{x:.0f} {y:.0f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
