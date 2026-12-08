import ctypes
from ctypes import wintypes
import hashlib
import struct
import sys

LOAD_LIBRARY_AS_DATAFILE = 0x00000002
RT_ICON = 3
RT_GROUP_ICON = 14


def parse_ico_frames(ico_path: str) -> list[tuple[int, int, bytes]]:
    data = open(ico_path, "rb").read()
    reserved, ico_type, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or ico_type != 1:
        raise RuntimeError(f"Invalid ICO header in {ico_path}: reserved={reserved} type={ico_type}")
    frames = []
    for index in range(count):
        w, h, _, _, _, _, size_bytes, offset = struct.unpack_from("<BBBBHHII", data, 6 + index * 16)
        dim_w = 256 if w == 0 else w
        dim_h = 256 if h == 0 else h
        frames.append((dim_w, dim_h, data[offset : offset + size_bytes]))
    return frames


def load_pe_icon_frames(exe_path: str) -> tuple[str, list[tuple[int, int, int, bytes]]]:
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    kernel32.LoadLibraryExW.argtypes = [wintypes.LPCWSTR, wintypes.HANDLE, wintypes.DWORD]
    kernel32.LoadLibraryExW.restype = wintypes.HMODULE
    kernel32.FreeLibrary.argtypes = [wintypes.HMODULE]
    kernel32.FreeLibrary.restype = wintypes.BOOL
    kernel32.FindResourceW.argtypes = [wintypes.HMODULE, ctypes.c_void_p, ctypes.c_void_p]
    kernel32.FindResourceW.restype = wintypes.HRSRC
    kernel32.SizeofResource.argtypes = [wintypes.HMODULE, wintypes.HRSRC]
    kernel32.SizeofResource.restype = wintypes.DWORD
    kernel32.LoadResource.argtypes = [wintypes.HMODULE, wintypes.HRSRC]
    kernel32.LoadResource.restype = wintypes.HGLOBAL
    kernel32.LockResource.argtypes = [wintypes.HGLOBAL]
    kernel32.LockResource.restype = ctypes.c_void_p

    enum_proc_type = ctypes.WINFUNCTYPE(
        wintypes.BOOL, wintypes.HMODULE, ctypes.c_void_p, ctypes.c_void_p, wintypes.LPARAM
    )
    kernel32.EnumResourceNamesW.argtypes = [
        wintypes.HMODULE,
        ctypes.c_void_p,
        enum_proc_type,
        wintypes.LPARAM,
    ]
    kernel32.EnumResourceNamesW.restype = wintypes.BOOL

    hmod = kernel32.LoadLibraryExW(exe_path, None, LOAD_LIBRARY_AS_DATAFILE)
    if not hmod:
        raise OSError(f"LoadLibraryExW failed for {exe_path}: err={ctypes.get_last_error()}")

    try:
        found_names: list[int | str] = []

        @enum_proc_type
        def on_res(_module, _res_type, name_ptr, _lparam):
            if name_ptr is None:
                return True
            if name_ptr < 0x10000:
                found_names.append(int(name_ptr))
            else:
                found_names.append(ctypes.wstring_at(name_ptr))
            return True

        kernel32.EnumResourceNamesW(hmod, ctypes.c_void_p(RT_GROUP_ICON), on_res, 0)
        if not found_names:
            raise RuntimeError(f"No RT_GROUP_ICON resources found in {exe_path}")

        group_id = found_names[0]
        if isinstance(group_id, int):
            group_res = kernel32.FindResourceW(hmod, ctypes.c_void_p(group_id), ctypes.c_void_p(RT_GROUP_ICON))
            group_label = f"#{group_id}"
        else:
            buf = ctypes.create_unicode_buffer(group_id)
            group_res = kernel32.FindResourceW(hmod, ctypes.cast(buf, ctypes.c_void_p), ctypes.c_void_p(RT_GROUP_ICON))
            group_label = group_id

        if not group_res:
            raise RuntimeError(f"FindResourceW failed for RT_GROUP_ICON {group_label}")

        group_size = kernel32.SizeofResource(hmod, group_res)
        group_handle = kernel32.LoadResource(hmod, group_res)
        group_ptr = kernel32.LockResource(group_handle)
        group_bytes = ctypes.string_at(group_ptr, group_size)

        _, res_type, count = struct.unpack_from("<HHH", group_bytes, 0)
        if res_type != 1:
            raise RuntimeError(f"Unexpected RT_GROUP_ICON type={res_type}")

        pe_frames = []
        for index in range(count):
            w, h, _, _, _, _, bytes_in_res, icon_id = struct.unpack_from("<BBBBHHIH", group_bytes, 6 + index * 14)
            dim_w = 256 if w == 0 else w
            dim_h = 256 if h == 0 else h
            icon_res = kernel32.FindResourceW(hmod, ctypes.c_void_p(icon_id), ctypes.c_void_p(RT_ICON))
            if not icon_res:
                raise RuntimeError(f"Missing RT_ICON #{icon_id}")
            icon_size = kernel32.SizeofResource(hmod, icon_res)
            icon_handle = kernel32.LoadResource(hmod, icon_res)
            icon_ptr = kernel32.LockResource(icon_handle)
            icon_bytes = ctypes.string_at(icon_ptr, icon_size)
            if len(icon_bytes) != bytes_in_res:
                raise RuntimeError(f"RT_ICON #{icon_id} size mismatch: {len(icon_bytes)} != {bytes_in_res}")
            pe_frames.append((icon_id, dim_w, dim_h, icon_bytes))

        return group_label, pe_frames
    finally:
        kernel32.FreeLibrary(hmod)


def main() -> int:
    if len(sys.argv) != 4:
        print("Usage: verify-win-pe-icon.py <exe_path> <ico_path> <out_txt>", file=sys.stderr)
        return 2

    exe_path, ico_path, out_txt = sys.argv[1], sys.argv[2], sys.argv[3]
    ico_frames = parse_ico_frames(ico_path)
    group_label, pe_frames = load_pe_icon_frames(exe_path)

    lines = [
        f"exe={exe_path}",
        f"ico={ico_path}",
        f"pe_group_icon={group_label}",
        f"ico_frame_count={len(ico_frames)}",
        f"pe_frame_count={len(pe_frames)}",
    ]

    ok = len(ico_frames) == len(pe_frames) and len(ico_frames) == 7
    if not ok:
        lines.append("ERROR: frame count mismatch")

    for idx, (ico_f, pe_f) in enumerate(zip(ico_frames, pe_frames)):
        ico_w, ico_h, ico_bytes = ico_f
        icon_id, pe_w, pe_h, pe_bytes = pe_f
        ico_sha = hashlib.sha256(ico_bytes).hexdigest()
        pe_sha = hashlib.sha256(pe_bytes).hexdigest()
        matched = (ico_w == pe_w) and (ico_h == pe_h) and (ico_bytes == pe_bytes)
        if not matched:
            ok = False
        lines.append(
            f"frame[{idx}] rt_icon=#{icon_id} ico={ico_w}x{ico_h}({len(ico_bytes)}B) "
            f"pe={pe_w}x{pe_h}({len(pe_bytes)}B) match={matched} sha256={pe_sha[:16]}"
        )

    lines.append(f"pe_icon_verified={'PASS' if ok else 'FAIL'}")
    report = "\n".join(lines) + "\n"
    with open(out_txt, "w", encoding="utf-8") as fh:
        fh.write(report)
    print(report, end="")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
