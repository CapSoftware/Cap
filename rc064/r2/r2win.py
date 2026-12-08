"""r2win.py: the rig's own windows for the focused-window row (round 2).

  r2win.py window   --title T --close-file F [--pos 480,240] [--size 960,600]
      a plain titled window, magenta with a white bar that moves on every refresh; it closes itself (a real
      window close, the process ends) as soon as the file F exists.
  r2win.py backdrop --stop-file F
      a borderless green window over the whole primary screen with a yellow bar that moves, kept at the bottom of
      the window order and never activated: it stands in for the desktop so frames can be told apart by colour.

Both print "ready <hwnd>" once shown. No stdlib-named module here; runs from its own folder."""
import argparse
import ctypes
import os
import sys
import time

ap = argparse.ArgumentParser()
ap.add_argument("kind", choices=["window", "backdrop"])
ap.add_argument("--title", default="r2-backdrop")
ap.add_argument("--close-file")
ap.add_argument("--stop-file")
ap.add_argument("--pos", default="480,240")
ap.add_argument("--size", default="960,600")
A = ap.parse_args()

os.environ.setdefault("PYGAME_HIDE_SUPPORT_PROMPT", "1")
os.environ.setdefault("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS", "0")
if sys.platform == "win32":
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)
    except Exception:  # noqa: BLE001
        pass
if A.kind == "backdrop":
    os.environ["SDL_VIDEO_WINDOW_POS"] = "0,0"
else:
    os.environ["SDL_VIDEO_WINDOW_POS"] = A.pos
import pygame  # noqa: E402

pygame.display.init()
if A.kind == "backdrop":
    info = pygame.display.Info()
    size = (info.current_w, info.current_h)
    screen = pygame.display.set_mode(size, pygame.NOFRAME)
    BG, BAR, bar_w, speed = (0, 150, 0), (230, 230, 0), 160, 500.0
else:
    size = tuple(int(x) for x in A.size.split(","))
    screen = pygame.display.set_mode(size)
    BG, BAR, bar_w, speed = (200, 0, 200), (255, 255, 255), 120, 900.0
pygame.display.set_caption(A.title)
hwnd = pygame.display.get_wm_info().get("window", 0)
screen.fill(BG)
pygame.display.flip()
if sys.platform == "win32" and A.kind == "backdrop":
    user32 = ctypes.windll.user32
    GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW = -20, 0x08000000, 0x00000080
    try:
        get = user32.GetWindowLongPtrW
        setl = user32.SetWindowLongPtrW
        get.restype = ctypes.c_ssize_t
        get.argtypes = [ctypes.c_void_p, ctypes.c_int]
        setl.restype = ctypes.c_ssize_t
        setl.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_ssize_t]
        setl(hwnd, GWL_EXSTYLE, get(hwnd, GWL_EXSTYLE) | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
    except Exception:  # noqa: BLE001
        pass


def to_bottom():
    if sys.platform == "win32":
        ctypes.windll.user32.SetWindowPos(ctypes.c_void_p(hwnd), ctypes.c_void_p(1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)


if A.kind == "backdrop":
    to_bottom()
print("ready", hwnd, flush=True)
clock = pygame.time.Clock()
t0 = time.perf_counter()
last = pygame.Rect(0, 0, 0, 0)
next_bottom = 0.0
running = True
while running:
    for event in pygame.event.get():
        if event.type == pygame.QUIT:
            running = False
    now = time.perf_counter() - t0
    if A.close_file and os.path.exists(A.close_file):
        break
    if A.stop_file and os.path.exists(A.stop_file):
        break
    x = int((now * speed) % (size[0] + bar_w)) - bar_w
    bar = pygame.Rect(x, 0, bar_w, size[1])
    screen.fill(BG, last)
    screen.fill(BAR, bar)
    pygame.display.update([last, bar])
    last = bar
    if A.kind == "backdrop" and now >= next_bottom:
        to_bottom()
        next_bottom = now + 1.0
    clock.tick(90)
pygame.display.quit()
pygame.quit()
