#!/usr/bin/env python3
"""Usage: find-pin.py <screen.png> <pin.png>

Finds a pinned image on a screenshot of the desktop and compares it pixel for
pixel, leaving out a 12-pixel band at its edges (a pin's rounded corners and
border). The pin should be a picture whose colours appear nowhere else on the
desktop (fixture-png.py with `invert`, over the plain coded wallpaper).
Prints `at=<x>,<y> changed=<n> of=<n>` or `at=none`."""
import os
import sys

EDGE = 12

source_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "region-diff.py")
# region-diff.py runs its comparison at import; only its reader is wanted.
namespace = {}
exec(compile(open(source_path).read().split("\ndef rect(")[0], source_path, "exec"), namespace)
read_png = namespace["read_png"]

screen_width, screen_height, screen = read_png(sys.argv[1])
pin_width, pin_height, pin = read_png(sys.argv[2])
found = None
# Any row of the picture finds it: the pin may draw its controls or a badge
# across one of them.
for middle in (pin_height // 2, pin_height // 4, pin_height * 3 // 4, EDGE + 2, pin_height - EDGE - 3):
    needle = pin[middle][EDGE * 3 : (pin_width - EDGE) * 3]
    for y in range(middle, screen_height - (pin_height - middle) + 1):
        x = screen[y].find(needle)
        while x != -1 and found is None:
            if x % 3 == 0:
                found = (x // 3 - EDGE, y - middle)
            else:
                x = screen[y].find(needle, x + 1)
        if found:
            break
    if found:
        break
if not found or found[0] < 0:
    print("at=none")
    sys.exit(0)
left, top = found
changed = compared = 0
for row in range(EDGE, pin_height - EDGE):
    a = pin[row][EDGE * 3 : (pin_width - EDGE) * 3]
    b = screen[top + row][(left + EDGE) * 3 : (left + pin_width - EDGE) * 3]
    compared += len(a) // 3
    if a != b:
        changed += sum(a[i : i + 3] != b[i : i + 3] for i in range(0, len(a), 3))
print(f"at={left},{top} changed={changed} of={compared}")
