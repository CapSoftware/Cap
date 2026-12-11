import os

from gi.repository import Gio, GLib


def own_host_name(bus):
    service = f"org.kde.StatusNotifierHost-{os.getpid()}-0"
    result = bus.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        GLib.Variant("(su)", (service, 4)),
        GLib.VariantType("(u)"),
        Gio.DBusCallFlags.NONE,
        3000,
    )
    if result.unpack()[0] != 1:
        raise RuntimeError("Could not own the test tray host name")
    print("ready", flush=True)
