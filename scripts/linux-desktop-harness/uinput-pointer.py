#!/usr/bin/env python3
"""A mouse and keyboard in the kernel: two uinput devices that the desktop's
libinput reads like real hardware. Runs on the host, as root, before the
desktop starts, and takes the same commands as mutter-pointer.py, one per
line, through a FIFO pair in <dir>: write a command to <dir>/in, read its
one-line answer from <dir>/out.

Usage: uinput-pointer.py <dir> <layout width> <layout height>
  click-at <x> <y>
  move-to <x> <y>
  drag <x1> <y1> <x2> <y2>
  scroll <x> <y> <steps> <ms between steps>   (wheel steps down at x, y)
  key <name>[+<name>...]                      (evdev key names, e.g. KEY_ESC or KEY_LEFTCTRL+KEY_C)
  layout <width> <height>                     (the desktop's real size)
The pointer is absolute: x, y are pixels of the whole desktop layout, which
KWin maps the device's range onto; `layout` says how big that layout is once
the desktop is up (the device's range stays the size it was made with).
"""
import os
import sys
import time

from evdev import AbsInfo, UInput, ecodes as e


def main() -> int:
    folder, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    os.makedirs(folder, exist_ok=True)
    for name in ("in", "out"):
        path = os.path.join(folder, name)
        if not os.path.exists(path):
            os.mkfifo(path)
        os.chmod(path, 0o666)
    pointer = UInput(
        {
            e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE],
            e.EV_ABS: [
                (e.ABS_X, AbsInfo(0, 0, width - 1, 0, 0, 0)),
                (e.ABS_Y, AbsInfo(0, 0, height - 1, 0, 0, 0)),
            ],
            e.EV_REL: [e.REL_WHEEL, e.REL_HWHEEL],
        },
        name="Cap harness pointer",
        input_props=[e.INPUT_PROP_POINTER],
    )
    keyboard = UInput(
        {e.EV_KEY: [code for name, code in e.ecodes.items() if name.startswith("KEY_") and code < 249]},
        name="Cap harness keyboard",
    )
    print(f"uinput devices: {pointer.device.path} {keyboard.device.path}", flush=True)

    layout = [width, height]

    def move(x: float, y: float) -> None:
        dx, dy = x * width / layout[0], y * height / layout[1]
        pointer.write(e.EV_ABS, e.ABS_X, int(min(max(round(dx), 0), width - 1)))
        pointer.write(e.EV_ABS, e.ABS_Y, int(min(max(round(dy), 0), height - 1)))
        pointer.syn()

    def button(down: bool) -> None:
        pointer.write(e.EV_KEY, e.BTN_LEFT, 1 if down else 0)
        pointer.syn()

    def run(parts: list[str]) -> str:
        if parts[0] == "move-to" and len(parts) == 3:
            move(float(parts[1]), float(parts[2]))
            return f"moved to {parts[1]},{parts[2]}"
        if parts[0] == "click-at" and len(parts) == 3:
            x, y = float(parts[1]), float(parts[2])
            move(x, y)
            time.sleep(0.15)
            button(True)
            time.sleep(0.08)
            button(False)
            return f"clicked at {x:.0f},{y:.0f}"
        if parts[0] == "drag" and len(parts) == 5:
            x1, y1, x2, y2 = (float(value) for value in parts[1:])
            move(x1, y1)
            time.sleep(0.2)
            button(True)
            for step in range(1, 11):
                time.sleep(0.03)
                move(x1 + (x2 - x1) * step / 10, y1 + (y2 - y1) * step / 10)
            time.sleep(0.2)
            button(False)
            return f"dragged {x1:.0f},{y1:.0f} to {x2:.0f},{y2:.0f}"
        if parts[0] == "scroll" and len(parts) == 5:
            x, y, steps, gap = float(parts[1]), float(parts[2]), int(parts[3]), int(parts[4]) / 1000
            move(x, y)
            time.sleep(0.2)
            for _ in range(steps):
                pointer.write(e.EV_REL, e.REL_WHEEL, -1)
                pointer.syn()
                time.sleep(gap)
            return f"scrolled {steps} steps at {x:.0f},{y:.0f}"
        if parts[0] == "layout" and len(parts) == 3:
            layout[:] = [int(parts[1]), int(parts[2])]
            return f"layout {layout[0]}x{layout[1]}"
        names = parts[1].split("+") if parts[0] == "key" and len(parts) == 2 else []
        if names and all(name in e.ecodes for name in names):
            # A chord: each key goes down in order and comes up in reverse.
            codes = [e.ecodes[name] for name in names]
            for code in codes:
                keyboard.write(e.EV_KEY, code, 1)
                keyboard.syn()
                time.sleep(0.05)
            for code in reversed(codes):
                keyboard.write(e.EV_KEY, code, 0)
                keyboard.syn()
                time.sleep(0.05)
            return f"pressed {parts[1]}"
        return f"unknown: {' '.join(parts)}"

    while True:
        with open(os.path.join(folder, "in")) as commands:
            lines = [line.split() for line in commands.read().splitlines() if line.strip()]
        for parts in lines:
            if parts == ["quit"]:
                return 0
            answer = run(parts)
            with open(os.path.join(folder, "out"), "w") as replies:
                replies.write(answer + "\n")


if __name__ == "__main__":
    sys.exit(main())
