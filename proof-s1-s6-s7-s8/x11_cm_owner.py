import ctypes
import sys


def main() -> None:
	x11 = ctypes.CDLL("libX11.so.6")
	x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
	x11.XOpenDisplay.restype = ctypes.c_void_p
	x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
	x11.XInternAtom.restype = ctypes.c_ulong
	x11.XGetSelectionOwner.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
	x11.XGetSelectionOwner.restype = ctypes.c_ulong
	x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
	dpy = x11.XOpenDisplay(None)
	if not dpy:
		print("0")
		sys.exit(1)
	atom = x11.XInternAtom(dpy, b"_NET_WM_CM_S0", 0)
	owner = x11.XGetSelectionOwner(dpy, atom)
	x11.XCloseDisplay(dpy)
	print(int(owner))


if __name__ == "__main__":
	main()
