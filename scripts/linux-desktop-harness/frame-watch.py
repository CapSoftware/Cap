#!/usr/bin/env python3
"""Usage: frame-watch.py <seconds> <out dir>

Watches the screen for <seconds>: on GNOME the first monitor through a Mutter
ScreenCast stream (every frame the compositor shows, at its refresh rate); on
Plasma the whole workspace through KWin's ScreenShot2 as fast as it answers
(the rate is printed). Writes
<out dir>/frames.txt: one line per frame that differs from the one before,
`<unix time> changed=<pixels> box=<x>,<y>,<w>x<h>`, with that frame saved as
<out dir>/frame-<n>.png. Prints `watching` once frames arrive and `frames=<n>
changed=<n> fps=<n>` at the end."""
import os
import sys
import time

from gi.repository import Gio, GLib
from PIL import Image, ImageChops

SCALE = 2  # compare at half size: a flash is far larger than a pixel
THRESHOLD = 24  # per-channel difference that counts as a change


class Diff:
    """Each frame against the one before: where anything changed, and when."""

    def __init__(self, out_dir):
        self.out_dir, self.previous, self.frames, self.changed, self.lines = out_dir, None, 0, 0, []
        self.started = None

    def add(self, frame, now):
        if self.started is None:
            self.started = now
            print("watching", flush=True)
        self.frames += 1
        previous, self.previous = self.previous, frame
        if previous is None:
            return
        mask = ImageChops.difference(frame, previous).convert("L").point(lambda v: 255 if v > THRESHOLD else 0)
        box = mask.getbbox()
        if box is None:
            return
        self.changed += 1
        x1, y1, x2, y2 = (v * SCALE for v in box)
        self.lines.append(f"{now:.3f} changed={mask.histogram()[255] * SCALE * SCALE} "
                          f"box={x1},{y1},{x2 - x1}x{y2 - y1} frame={self.changed}")
        if self.changed <= 40:
            frame.save(os.path.join(self.out_dir, f"frame-{self.changed}.png"))

    def finish(self, now):
        with open(os.path.join(self.out_dir, "frames.txt"), "w") as file:
            file.write("\n".join(self.lines) + "\n")
        seconds = max(now - (self.started or now), 0.001)
        print(f"frames={self.frames} changed={self.changed} fps={self.frames / seconds:.1f}", flush=True)


def watch_kwin(seconds, out_dir) -> int:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    diff = Diff(out_dir)
    end = time.time() + seconds
    while time.time() < end:
        read_end, write_end = os.pipe()
        try:
            reply, _ = bus.call_with_unix_fd_list_sync(
                "org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2", "CaptureWorkspace",
                GLib.Variant("(a{sv}h)", ({}, 0)), GLib.VariantType("(a{sv})"), Gio.DBusCallFlags.NONE, 5000,
                Gio.UnixFDList.new_from_array([write_end]), None)
        except GLib.Error as error:
            os.close(read_end)
            print(f"no capture: {error.message}", flush=True)
            return 1
        meta = reply.unpack()[0]
        chunks = []
        with os.fdopen(read_end, "rb") as pipe:
            while chunk := pipe.read(1 << 20):
                chunks.append(chunk)
        data = b"".join(chunks)
        width, height, stride = int(meta["width"]), int(meta["height"]), int(meta["stride"])
        if len(data) < stride * height:
            continue
        frame = Image.frombuffer("RGBA", (width, height), data, "raw", "BGRA", stride, 1).convert("RGB")
        diff.add(frame.resize((width // SCALE, height // SCALE)), time.time())
    diff.finish(time.time())
    return 0


def main() -> int:
    seconds, out_dir = float(sys.argv[1]), sys.argv[2]
    os.makedirs(out_dir, exist_ok=True)
    if "KDE" in os.environ.get("XDG_CURRENT_DESKTOP", ""):
        return watch_kwin(seconds, out_dir)
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import Gst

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
    diff = Diff(out_dir)

    def on_sample(appsink):
        sample = appsink.emit("pull-sample")
        buffer = sample.get_buffer()
        ok, info = buffer.map(Gst.MapFlags.READ)
        if not ok:
            return Gst.FlowReturn.OK
        data = bytes(info.data)
        buffer.unmap(info)
        if len(data) >= 960 * 540 * 3:
            diff.add(Image.frombytes("RGB", (960, 540), data), time.time())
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
    diff.finish(time.time())
    return 0


if __name__ == "__main__":
    sys.exit(main())
