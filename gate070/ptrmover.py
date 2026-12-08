#!/usr/bin/env python3
"""ptrmover.py steady|rest [REST_FILE]: move the pointer for the Linux fixture with xdotool, about 30 steps a second,
for 40 s (it outlives the 12 s recording), with a click every 45 steps as the ordinary fixture.
  steady  a triangle sweep in x and y: constant ordinary speed, no jump, never stops before the recording has ended
  rest    the same sweep until the wall-clock time written in REST_FILE (epoch seconds, written by the job just
          before the recorder is launched), then the pointer stands still for the rest of the 40 s
Prints one line per second: time, x, y, moving or resting."""
import os, subprocess, sys, time

mode = sys.argv[1]
rest_file = sys.argv[2] if len(sys.argv) > 2 else None
t0 = time.time()
i = 0
last = 0


def tri(i, period, amp):
    t = i % period
    half = period // 2
    v = t if t < half else period - t
    return (v - half / 2) * 2 * amp / half


x = y = None
while time.time() - t0 < 40:
    rest_at = None
    if mode == "rest" and rest_file and os.path.exists(rest_file):
        try:
            rest_at = float(open(rest_file).read().strip())
        except ValueError:
            rest_at = None
    resting = rest_at is not None and time.time() >= rest_at
    if not resting:
        x = int(960 + tri(i, 80, 700))
        y = int(540 + tri(i, 120, 380))
        subprocess.run(["xdotool", "mousemove", str(x), str(y)])
        if i % 45 == 0 and i:
            subprocess.run(["xdotool", "click", "1"])
        i += 1
    if int(time.time()) != last:
        last = int(time.time())
        print(f"{time.time():.3f} {x} {y} {'resting' if resting else 'moving'}", flush=True)
    time.sleep(0.033)
