#!/usr/bin/env python3
"""Drive Cap's tray item the way a tray host does, from one long-lived bus
connection. Commands on stdin, one result line each on stdout:
  wait <seconds>        wait for an item whose Id is "cap"
  rows                  print the menu rows (label|id|enabled|toggle)
  click <regex>         send dbusmenu Event clicked to the first enabled row whose path
                        (Parent>Row) matches
  activate              call Activate(0, 0) on the item
"""
import re
import sys
import time

from gi.repository import Gio, GLib

from sni_host import own_host_name

bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(dest, path, iface, method, args, rtype=None):
    return bus.call_sync(dest, path, iface, method, args,
                         GLib.VariantType(rtype) if rtype else None,
                         Gio.DBusCallFlags.NONE, 3000)


def prop(dest, path, iface, name):
    return call(dest, path, "org.freedesktop.DBus.Properties", "Get",
                GLib.Variant("(ss)", (iface, name)), "(v)").unpack()[0]


def find_cap():
    try:
        items = prop("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher",
                     "org.kde.StatusNotifierWatcher", "RegisteredStatusNotifierItems")
    except GLib.Error:
        return None
    for item in items:
        if "@" in item:
            dest, path = item.split("@", 1)
        else:
            dest, _, rest = item.partition("/")
            path = "/" + rest
        try:
            if prop(dest, path, "org.kde.StatusNotifierItem", "Id") == "cap":
                return dest, path, prop(dest, path, "org.kde.StatusNotifierItem", "Menu")
        except GLib.Error:
            continue
    return None


def rows(cap):
    dest, _, menu = cap
    layout = call(dest, menu, "com.canonical.dbusmenu", "GetLayout",
                  GLib.Variant("(iias)", (0, -1, [])), "(u(ia{sv}av))").unpack()
    out = []

    def walk(node, depth, parent):
        nid, props, children = node
        label = props.get("label", "").replace("__", "_")
        path = f"{parent}>{label}" if parent else label
        if nid != 0 and props.get("type") != "separator":
            out.append((depth, nid, path, props.get("enabled", True), props.get("toggle-state")))
        for child in children:
            walk(child, depth + 1, path if nid != 0 else "")
    walk(layout[1], 0, "")
    return out


def wait_for_cap(seconds):
    deadline = time.time() + seconds
    cap = find_cap()
    for _ in range(int(seconds * 4)):
        if cap is not None or time.time() > deadline:
            break
        time.sleep(0.25)
        cap = find_cap()
    return cap


def main():
    own_host_name(bus)
    cap = None
    for line in sys.stdin:
        cmd, _, arg = line.strip().partition(" ")
        try:
            if cmd == "wait":
                cap = wait_for_cap(float(arg or 20))
                print(f"wait {'found ' + cap[0] + cap[1] if cap else 'none'}", flush=True)
            elif cmd == "rows":
                cap = cap or find_cap()
                print("rows " + " || ".join(
                    f"{'  ' * (d - 1)}{l}|{i}|{'on' if e else 'off'}|{t}"
                    for d, i, l, e, t in rows(cap)), flush=True)
            elif cmd == "click":
                cap = cap or find_cap()
                pattern = re.compile(arg)
                row = next((r for r in rows(cap) if r[3] and pattern.search(r[2])), None)
                if row is None:
                    print(f"click {arg}: no enabled row", flush=True)
                    continue
                call(cap[0], cap[2], "com.canonical.dbusmenu", "Event",
                     GLib.Variant("(isvu)", (row[1], "clicked", GLib.Variant("i", 0), 0)))
                print(f"click {arg}: sent to row {row[1]} {row[2]!r} at {time.time():.3f}", flush=True)
            elif cmd == "activate":
                cap = cap or find_cap()
                call(cap[0], cap[1], "org.kde.StatusNotifierItem", "Activate",
                     GLib.Variant("(ii)", (0, 0)))
                print(f"activate sent at {time.time():.3f}", flush=True)
        except Exception as error:  # report and keep the host connection up
            print(f"{cmd} failed: {error}", flush=True)


if __name__ == "__main__":
    main()
