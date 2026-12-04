#!/usr/bin/env python3
"""Usage: frame-watch.py <seconds> <out dir>

Watches the first monitor through a Mutter ScreenCast stream (every frame the
compositor shows, at its refresh rate) for <seconds>, and writes
<out dir>/frames.txt: one line per frame that differs from the one before,
`<unix time> changed=<pixels> box=<x>,<y>,<w>x<h>`, with that frame saved as
<out dir>/frame-<n>.png. Prints `watching` once frames arrive and `frames=<n>
changed=<n>` at the end. GNOME only."""
import os
import sys
import time

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst  # noqa: E402
from PIL import Image, ImageChops  # noqa: E402

SCALE = 2  # compare at half size: a flash is far larger than a pixel
THRESHOLD = 24  # per-channel difference that counts as a change


def main() -> int:
    seconds, out_dir = float(sys.argv[1]), sys.argv[2]
    os.makedirs(out_dir, exist_ok=True)
    Gst.init(None)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def call(path, interface, method, args=None, reply=None):
        return bus.call_sync("org.gnome.Mutter.ScreenCast", path, interface, method, args, reply,
                             Gio.DBusCallFlags.NONE, 5000)

    session = call("/org/gnome/Mutter/ScreenCast", "org.gnome.Mutter.ScreenCast", "CreateSession",
                   GLib.Variant("(a{sv})", ({},)), GLib.VariantType("(o)")).unpack()[0]
    stream = call(session, "org.gnome.Mutter.ScreenCast.Session", "RecordMonitor",
                  GLib.Variant("(sa{sv})", ("", {"cursor-mode": GLib.Variant("u", 0)})),
                  GLib.VariantType("(o)")).unpack()[0]
    loop = GLib.MainLoop()
    node = {}

    def on_signal(_conn, _sender, _path, _iface, signal, params):
        if signal == "PipeWireStreamAdded":
            node["id"] = params.unpack()[0]
            loop.quit()

    bus.signal_subscribe("org.gnome.Mutter.ScreenCast", "org.gnome.Mutter.ScreenCast.Stream",
                         "PipeWireStreamAdded", stream, None, Gio.DBusSignalFlags.NONE, on_signal)
    call(session, "org.gnome.Mutter.ScreenCast.Session", "Start")
    GLib.timeout_add_seconds(10, loop.quit)
    loop.run()
    if "id" not in node:
        print("no stream", flush=True)
        return 1

    pipeline = Gst.parse_launch(
        f"pipewiresrc path={node['id']} do-timestamp=true always-copy=true ! videoconvert ! "
        "videoscale ! video/x-raw,format=RGB,width=960,height=540 ! "
        "appsink name=sink emit-signals=true sync=false max-buffers=4 drop=false")
    sink = pipeline.get_by_name("sink")
    state = {"previous": None, "frames": 0, "changed": 0, "lines": [], "started": None}

    def on_sample(appsink):
        sample = appsink.emit("pull-sample")
        buffer = sample.get_buffer()
        ok, info = buffer.map(Gst.MapFlags.READ)
        if not ok:
            return Gst.FlowReturn.OK
        data = bytes(info.data)
        buffer.unmap(info)
        if len(data) < 960 * 540 * 3:
            return Gst.FlowReturn.OK
        now = time.time()
        if state["started"] is None:
            state["started"] = now
            print("watching", flush=True)
        state["frames"] += 1
        frame = Image.frombytes("RGB", (960, 540), data)
        previous = state["previous"]
        state["previous"] = frame
        if previous is None:
            return Gst.FlowReturn.OK
        mask = ImageChops.difference(frame, previous).convert("L").point(lambda v: 255 if v > THRESHOLD else 0)
        box = mask.getbbox()
        if box is None:
            return Gst.FlowReturn.OK
        changed = mask.histogram()[255]
        state["changed"] += 1
        n = state["changed"]
        x1, y1, x2, y2 = (v * SCALE for v in box)
        state["lines"].append(f"{now:.3f} changed={changed * SCALE * SCALE} box={x1},{y1},{x2 - x1}x{y2 - y1} frame={n}")
        if n <= 40:
            frame.save(os.path.join(out_dir, f"frame-{n}.png"))
        return Gst.FlowReturn.OK

    sink.connect("new-sample", on_sample)
    pipeline.set_state(Gst.State.PLAYING)
    end = GLib.MainLoop()
    GLib.timeout_add(int(seconds * 1000), end.quit)
    end.run()
    pipeline.set_state(Gst.State.NULL)
    try:
        call(session, "org.gnome.Mutter.ScreenCast.Session", "Stop")
    except GLib.Error:
        pass
    with open(os.path.join(out_dir, "frames.txt"), "w") as file:
        file.write("\n".join(state["lines"]) + "\n")
    print(f"frames={state['frames']} changed={state['changed']}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
