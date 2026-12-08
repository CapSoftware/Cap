import pathlib

p = pathlib.Path("apps/desktop-gpui/src/editor_export.rs")
raw = p.read_bytes()
nl = b"\r\n" if b"\r\n" in raw else b"\n"
head = b"        Some(tr::editor::export::advanced::force_ffmpeg_description_windows())" + nl
base = nl.join([
    b"        None.filter(|_: &&str| {",
    b"            !tr::editor::export::advanced::force_ffmpeg_description_windows().is_empty()",
    b"        })",
    b"",
])
assert raw.count(head) == 1, raw.count(head)
p.write_bytes(raw.replace(head, base))
print("the helper now offers the row on macOS only, as the base does")
