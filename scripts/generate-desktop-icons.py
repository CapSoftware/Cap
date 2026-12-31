#!/usr/bin/env python3

from __future__ import annotations

import io
import shutil
import struct
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageFilter

REPO_ROOT = Path(__file__).resolve().parent.parent
SOURCE_SVG = REPO_ROOT / "apps/web/public/cap-icon.svg"
DESKTOP_DIR = REPO_ROOT / "apps/desktop-gpui"
ICONS_DIR = DESKTOP_DIR / "icons"
ASSETS_DIR = DESKTOP_DIR / "assets"
TRAY_DIR = ASSETS_DIR / "tray"

MACOS_TRAY_SIZE = 144
WINDOWS_TRAY_SIZE = 424
LINUX_STOP_TRAY_SIZE = 424

MACOS_TRAY_OUTER_R = 62.0
MACOS_TRAY_MID_R = MACOS_TRAY_OUTER_R * 13.0 / 16.0
MACOS_TRAY_INNER_R = MACOS_TRAY_OUTER_R * 10.0 / 16.0
MACOS_TRAY_INNER_OPACITY = 115.0 / 255.0

LINUX_STOP_OUTER_R = 184.0
LINUX_STOP_MID_R = LINUX_STOP_OUTER_R * 13.0 / 16.0
LINUX_STOP_INNER_R = LINUX_STOP_OUTER_R * 10.0 / 16.0
LINUX_STOP_INNER_OPACITY = 105.0 / 255.0


def require_rsvg_convert() -> str:
    binary = shutil.which("rsvg-convert")
    if binary is None:
        sys.exit("rsvg-convert is required to render apps/web/public/cap-icon.svg")
    return binary


def run_rsvg_convert(args: list[str], svg_input: bytes | None = None) -> Image.Image:
    rsvg = require_rsvg_convert()
    proc = subprocess.run(
        [rsvg, *args],
        input=svg_input,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        err = proc.stderr.decode("utf-8", errors="replace").strip()
        raise RuntimeError(f"rsvg-convert failed (exit {proc.returncode}): {err}")
    return Image.open(io.BytesIO(proc.stdout)).convert("RGBA")


def rasterize_svg_file(svg_path: Path, size: int) -> Image.Image:
    return run_rsvg_convert(["-w", str(size), "-h", str(size), str(svg_path)])


def rasterize_svg_markup(svg_markup: str, size: int) -> Image.Image:
    return run_rsvg_convert(
        ["-w", str(size), "-h", str(size)],
        svg_input=svg_markup.encode("utf-8"),
    )


def save_png(image: Image.Image, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    image.save(dest, format="PNG", optimize=True)


def png_bytes(image: Image.Image) -> bytes:
    buf = io.BytesIO()
    image.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def place_tile_with_shadow(
    tile: Image.Image,
    canvas_size: int,
    tile_size: int,
    y_offset: int | None = None,
    shadow_blur: float = 0.0,
    shadow_dy: float = 0.0,
    shadow_alpha: float = 0.0,
) -> Image.Image:
    resized = (
        tile
        if tile.size == (tile_size, tile_size)
        else tile.resize((tile_size, tile_size), Image.Resampling.LANCZOS)
    )
    x = (canvas_size - tile_size) // 2
    y = (canvas_size - tile_size) // 2 if y_offset is None else y_offset

    canvas = Image.new("RGBA", (canvas_size, canvas_size), (0, 0, 0, 0))
    if shadow_alpha > 0.0 and shadow_blur > 0.0:
        alpha_mask = Image.new("L", (canvas_size, canvas_size), 0)
        alpha_mask.paste(resized.getchannel("A"), (x, y + round(shadow_dy)))
        blurred = alpha_mask.filter(ImageFilter.GaussianBlur(radius=shadow_blur))
        scaled = blurred.point(lambda value: min(255, round(value * shadow_alpha)))
        shadow = Image.new("RGBA", (canvas_size, canvas_size), (0, 0, 0, 0))
        shadow.putalpha(scaled)
        canvas = Image.alpha_composite(canvas, shadow)

    tile_layer = Image.new("RGBA", (canvas_size, canvas_size), (0, 0, 0, 0))
    tile_layer.paste(resized, (x, y))
    return Image.alpha_composite(canvas, tile_layer)


def pack_icns_rle_channel(data: bytes) -> bytes:
    out = bytearray()
    n = len(data)
    i = 0
    while i < n:
        run_len = 1
        while i + run_len < n and run_len < 130 and data[i + run_len] == data[i]:
            run_len += 1
        if run_len >= 3:
            out.append(run_len - 3 + 128)
            out.append(data[i])
            i += run_len
            continue
        lit_start = i
        i += 1
        while i < n and (i - lit_start) < 128:
            if i + 2 < n and data[i] == data[i + 1] == data[i + 2]:
                break
            i += 1
        lit = data[lit_start:i]
        out.append(len(lit) - 1)
        out.extend(lit)
    return bytes(out)


def encode_legacy_icns_pair(image: Image.Image, color_tag: bytes, mask_tag: bytes) -> list[tuple[bytes, bytes]]:
    rgba = image.convert("RGBA")
    r = pack_icns_rle_channel(rgba.getchannel("R").tobytes())
    g = pack_icns_rle_channel(rgba.getchannel("G").tobytes())
    b = pack_icns_rle_channel(rgba.getchannel("B").tobytes())
    a = rgba.getchannel("A").tobytes()
    return [(color_tag, r + g + b), (mask_tag, a)]


def write_icns(iconset_images: dict[str, Image.Image], dest: Path) -> None:
    chunks: list[tuple[bytes, bytes]] = []
    chunks.extend(encode_legacy_icns_pair(iconset_images["icon_16x16.png"], b"is32", b"s8mk"))
    chunks.extend(encode_legacy_icns_pair(iconset_images["icon_32x32.png"], b"il32", b"l8mk"))
    png_specs = [
        (b"ic11", "icon_16x16@2x.png"),
        (b"ic12", "icon_32x32@2x.png"),
        (b"ic07", "icon_128x128.png"),
        (b"ic13", "icon_128x128@2x.png"),
        (b"ic08", "icon_256x256.png"),
        (b"ic14", "icon_256x256@2x.png"),
        (b"ic09", "icon_512x512.png"),
        (b"ic10", "icon_512x512@2x.png"),
    ]
    for tag, filename in png_specs:
        chunks.append((tag, png_bytes(iconset_images[filename])))

    body = b"".join(struct.pack(">4sI", tag, len(payload) + 8) + payload for tag, payload in chunks)
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(struct.pack(">4sI", b"icns", len(body) + 8) + body)


def write_ico(frames: list[Image.Image], dest: Path) -> None:
    payloads = [png_bytes(frame.convert("RGBA")) for frame in frames]
    count = len(frames)
    header = struct.pack("<HHH", 0, 1, count)
    offset = 6 + count * 16
    directory = bytearray()
    for frame, payload in zip(frames, payloads):
        w, h = frame.size
        directory.extend(
            struct.pack(
                "<BBBBHHII",
                0 if w >= 256 else w,
                0 if h >= 256 else h,
                0,
                0,
                1,
                32,
                len(payload),
                offset,
            )
        )
        offset += len(payload)
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(header + bytes(directory) + b"".join(payloads))


def force_template_black(image: Image.Image) -> Image.Image:
    alpha = image.convert("RGBA").getchannel("A")
    zero = Image.new("L", image.size, 0)
    return Image.merge("RGBA", (zero, zero, zero, alpha))


def annulus_path(cx: float, cy: float, r_outer: float, r_inner: float) -> str:
    return (
        f"M {cx - r_outer:.4f},{cy:.4f} "
        f"A {r_outer:.4f},{r_outer:.4f} 0 1,0 {cx + r_outer:.4f},{cy:.4f} "
        f"A {r_outer:.4f},{r_outer:.4f} 0 1,0 {cx - r_outer:.4f},{cy:.4f} Z "
        f"M {cx - r_inner:.4f},{cy:.4f} "
        f"A {r_inner:.4f},{r_inner:.4f} 0 1,1 {cx + r_inner:.4f},{cy:.4f} "
        f"A {r_inner:.4f},{r_inner:.4f} 0 1,1 {cx - r_inner:.4f},{cy:.4f} Z"
    )


def render_macos_tray_icon(variant: str) -> Image.Image:
    size = MACOS_TRAY_SIZE
    cx = cy = size / 2.0
    # Overlap the inner ring slightly under the opaque outer ring to avoid a seam at r_mid.
    inner_band = annulus_path(cx, cy, MACOS_TRAY_MID_R + 0.75, MACOS_TRAY_INNER_R)
    outer_band = annulus_path(cx, cy, MACOS_TRAY_OUTER_R, MACOS_TRAY_MID_R)

    badge_cx = 112.0
    badge_cy = 112.0
    cutout_r = 33.0

    mask_defs = ""
    ring_mask_attr = ""
    badge_svg = ""

    if variant == "recording":
        mask_defs = f"""
  <defs>
    <mask id="cut">
      <rect width="{size}" height="{size}" fill="#FFFFFF"/>
      <circle cx="{badge_cx}" cy="{badge_cy}" r="{cutout_r}" fill="#000000"/>
    </mask>
  </defs>"""
        ring_mask_attr = ' mask="url(#cut)"'
        badge_svg = f'  <circle cx="{badge_cx}" cy="{badge_cy}" r="23" fill="#000000"/>'
    elif variant == "paused":
        mask_defs = f"""
  <defs>
    <mask id="cut">
      <rect width="{size}" height="{size}" fill="#FFFFFF"/>
      <circle cx="{badge_cx}" cy="{badge_cy}" r="35" fill="#000000"/>
    </mask>
  </defs>"""
        ring_mask_attr = ' mask="url(#cut)"'
        badge_svg = (
            '  <rect x="91" y="90" width="15" height="44" rx="5.5" fill="#000000"/>\n'
            '  <rect x="118" y="90" width="15" height="44" rx="5.5" fill="#000000"/>'
        )
    elif variant != "idle":
        raise ValueError(f"unknown macOS tray variant: {variant}")

    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" fill="none">{mask_defs}
  <g{ring_mask_attr}>
    <path d="{inner_band}" fill="#000000" fill-opacity="{MACOS_TRAY_INNER_OPACITY:.6f}" fill-rule="evenodd"/>
    <path d="{outer_band}" fill="#000000" fill-rule="evenodd"/>
  </g>
{badge_svg}
</svg>
"""
    supersampled = rasterize_svg_markup(svg, size * 4)
    downsampled = supersampled.resize((size, size), Image.Resampling.LANCZOS)
    return force_template_black(downsampled)


def render_windows_tray_badge(variant: str) -> Image.Image:
    size = WINDOWS_TRAY_SIZE
    # Keep the badge strictly inside x > 212, y > 212 so the top-left quadrant
    # remains byte-identical to tray-default-icon.png.
    cx = 324.0
    cy = 324.0
    halo_r = 100.0
    dot_r = 82.0

    if variant == "recording":
        badge_body = f"""
  <circle cx="{cx}" cy="{cy}" r="{halo_r}" fill="#FFFFFF"/>
  <circle cx="{cx}" cy="{cy}" r="{halo_r - 2.5}" stroke="#0F172A" stroke-opacity="0.14" stroke-width="5"/>
  <circle cx="{cx}" cy="{cy}" r="{dot_r}" fill="#EF4444"/>"""
    elif variant == "paused":
        bar_w = 28.0
        bar_h = 84.0
        bar_gap = 22.0
        bar_rx = 10.0
        left_x = cx - bar_gap / 2.0 - bar_w
        right_x = cx + bar_gap / 2.0
        top_y = cy - bar_h / 2.0
        badge_body = f"""
  <circle cx="{cx}" cy="{cy}" r="{halo_r}" fill="#FFFFFF"/>
  <circle cx="{cx}" cy="{cy}" r="{halo_r - 2.5}" stroke="#0F172A" stroke-opacity="0.14" stroke-width="5"/>
  <circle cx="{cx}" cy="{cy}" r="{dot_r}" fill="#F59E0B"/>
  <rect x="{left_x:.2f}" y="{top_y:.2f}" width="{bar_w:.2f}" height="{bar_h:.2f}" rx="{bar_rx:.2f}" fill="#FFFFFF"/>
  <rect x="{right_x:.2f}" y="{top_y:.2f}" width="{bar_w:.2f}" height="{bar_h:.2f}" rx="{bar_rx:.2f}" fill="#FFFFFF"/>"""
    else:
        raise ValueError(f"unknown Windows tray variant: {variant}")

    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" fill="none">{badge_body}
</svg>
"""
    supersampled = rasterize_svg_markup(svg, size * 2)
    return supersampled.resize((size, size), Image.Resampling.LANCZOS)


def render_linux_stop_tray_icon() -> Image.Image:
    size = LINUX_STOP_TRAY_SIZE
    cx = cy = size / 2.0
    inner_band = annulus_path(cx, cy, LINUX_STOP_MID_R + 1.5, LINUX_STOP_INNER_R)
    outer_band = annulus_path(cx, cy, LINUX_STOP_OUTER_R, LINUX_STOP_MID_R)
    stop_size = 112.0
    stop_x = cx - stop_size / 2.0
    stop_y = cy - stop_size / 2.0

    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" fill="none">
  <path d="{inner_band}" fill="#000000" fill-opacity="{LINUX_STOP_INNER_OPACITY:.6f}" fill-rule="evenodd"/>
  <path d="{outer_band}" fill="#000000" fill-rule="evenodd"/>
  <rect x="{stop_x:.2f}" y="{stop_y:.2f}" width="{stop_size:.2f}" height="{stop_size:.2f}" rx="24" fill="#000000"/>
</svg>
"""
    supersampled = rasterize_svg_markup(svg, size * 2)
    downsampled = supersampled.resize((size, size), Image.Resampling.LANCZOS)
    return force_template_black(downsampled)


def generate_app_icons() -> None:
    master_tile = rasterize_svg_file(SOURCE_SVG, 1024)
    small_source = rasterize_svg_file(SOURCE_SVG, 256)

    macos_hig_1024 = place_tile_with_shadow(
        master_tile,
        canvas_size=1024,
        tile_size=824,
        y_offset=100,
        shadow_blur=18.0,
        shadow_dy=12.0,
        shadow_alpha=0.28,
    )

    iconset: dict[str, Image.Image] = {
        "icon_16x16.png": macos_hig_1024.resize((16, 16), Image.Resampling.LANCZOS),
        "icon_16x16@2x.png": macos_hig_1024.resize((32, 32), Image.Resampling.LANCZOS),
        "icon_32x32.png": macos_hig_1024.resize((32, 32), Image.Resampling.LANCZOS),
        "icon_32x32@2x.png": macos_hig_1024.resize((64, 64), Image.Resampling.LANCZOS),
        "icon_128x128.png": macos_hig_1024.resize((128, 128), Image.Resampling.LANCZOS),
        "icon_128x128@2x.png": macos_hig_1024.resize((256, 256), Image.Resampling.LANCZOS),
        "icon_256x256.png": macos_hig_1024.resize((256, 256), Image.Resampling.LANCZOS),
        "icon_256x256@2x.png": macos_hig_1024.resize((512, 512), Image.Resampling.LANCZOS),
        "icon_512x512.png": macos_hig_1024.resize((512, 512), Image.Resampling.LANCZOS),
        "icon_512x512@2x.png": macos_hig_1024,
    }
    write_icns(iconset, ICONS_DIR / "macos/icon.icns")

    dock_512 = macos_hig_1024.resize((512, 512), Image.Resampling.LANCZOS)
    save_png(dock_512, ASSETS_DIR / "dock-icon.png")
    save_png(dock_512, ICONS_DIR / "icon.png")

    save_png(small_source.resize((32, 32), Image.Resampling.LANCZOS), ICONS_DIR / "32x32.png")

    hicolor_128_master = place_tile_with_shadow(
        master_tile,
        canvas_size=1024,
        tile_size=896,
        y_offset=64,
        shadow_blur=14.0,
        shadow_dy=8.0,
        shadow_alpha=0.20,
    )
    save_png(
        hicolor_128_master.resize((128, 128), Image.Resampling.LANCZOS),
        ICONS_DIR / "128x128.png",
    )

    hicolor_256_master = place_tile_with_shadow(
        master_tile,
        canvas_size=1024,
        tile_size=880,
        y_offset=72,
        shadow_blur=14.0,
        shadow_dy=8.0,
        shadow_alpha=0.20,
    )
    save_png(
        hicolor_256_master.resize((256, 256), Image.Resampling.LANCZOS),
        ICONS_DIR / "128x128@2x.png",
    )
    save_png(
        hicolor_256_master.resize((310, 310), Image.Resampling.LANCZOS),
        ICONS_DIR / "Square310x310Logo.png",
    )

    windows_inset_master = place_tile_with_shadow(
        master_tile,
        canvas_size=1024,
        tile_size=900,
        y_offset=62,
        shadow_blur=14.0,
        shadow_dy=8.0,
        shadow_alpha=0.20,
    )
    ico_frames = [
        small_source.resize((16, 16), Image.Resampling.LANCZOS),
        small_source.resize((24, 24), Image.Resampling.LANCZOS),
        small_source.resize((32, 32), Image.Resampling.LANCZOS),
        windows_inset_master.resize((48, 48), Image.Resampling.LANCZOS),
        windows_inset_master.resize((64, 64), Image.Resampling.LANCZOS),
        windows_inset_master.resize((128, 128), Image.Resampling.LANCZOS),
        windows_inset_master.resize((256, 256), Image.Resampling.LANCZOS),
    ]
    write_ico(ico_frames, ICONS_DIR / "icon.ico")


def generate_tray_icons() -> None:
    save_png(render_macos_tray_icon("idle"), TRAY_DIR / "tray-icon.png")
    save_png(render_macos_tray_icon("recording"), TRAY_DIR / "tray-icon-recording.png")
    save_png(render_macos_tray_icon("paused"), TRAY_DIR / "tray-icon-paused.png")

    windows_tile_source = rasterize_svg_file(SOURCE_SVG, 780)
    windows_default = place_tile_with_shadow(
        windows_tile_source,
        canvas_size=WINDOWS_TRAY_SIZE,
        tile_size=390,
        y_offset=17,
    )
    save_png(windows_default, TRAY_DIR / "tray-default-icon.png")

    windows_recording = Image.alpha_composite(
        windows_default, render_windows_tray_badge("recording")
    )
    save_png(windows_recording, TRAY_DIR / "tray-icon-windows-recording.png")

    windows_paused = Image.alpha_composite(
        windows_default, render_windows_tray_badge("paused")
    )
    save_png(windows_paused, TRAY_DIR / "tray-icon-windows-paused.png")

    save_png(render_linux_stop_tray_icon(), TRAY_DIR / "tray-stop-icon.png")


def require(condition: bool, message: str) -> None:
    if not condition:
        raise RuntimeError(message)


def verify_outputs() -> None:
    expected_pngs = {
        ASSETS_DIR / "dock-icon.png": (512, 512),
        ICONS_DIR / "icon.png": (512, 512),
        ICONS_DIR / "32x32.png": (32, 32),
        ICONS_DIR / "128x128.png": (128, 128),
        ICONS_DIR / "128x128@2x.png": (256, 256),
        ICONS_DIR / "Square310x310Logo.png": (310, 310),
    }
    for path, expected_size in expected_pngs.items():
        im = Image.open(path).convert("RGBA")
        require(im.size == expected_size, f"{path}: expected {expected_size}, got {im.size}")

    mac_marks = [
        TRAY_DIR / "tray-icon.png",
        TRAY_DIR / "tray-icon-recording.png",
        TRAY_DIR / "tray-icon-paused.png",
    ]
    for path in mac_marks:
        im = Image.open(path).convert("RGBA")
        require(im.size == (MACOS_TRAY_SIZE, MACOS_TRAY_SIZE), f"{path}: bad size {im.size}")
        raw = im.tobytes()
        require(
            all(
                raw[i] == 0 and raw[i + 1] == 0 and raw[i + 2] == 0
                for i in range(0, len(raw), 4)
            ),
            f"{path}: non-black RGB pixel",
        )
        require(
            any(raw[i + 3] == 255 for i in range(0, len(raw), 4)),
            f"{path}: missing opaque pixel",
        )

    win_base = Image.open(TRAY_DIR / "tray-default-icon.png").convert("RGBA")
    require(win_base.size == (WINDOWS_TRAY_SIZE, WINDOWS_TRAY_SIZE), "tray-default-icon.png size")
    for name in ("tray-icon-windows-recording.png", "tray-icon-windows-paused.png"):
        badged = Image.open(TRAY_DIR / name).convert("RGBA")
        require(badged.size == win_base.size, f"{name}: size mismatch")
        half_w, half_h = win_base.size[0] // 2, win_base.size[1] // 2
        for y in range(half_h):
            for x in range(half_w):
                require(
                    win_base.getpixel((x, y)) == badged.getpixel((x, y)),
                    f"{name}: top-left quadrant mismatch at ({x}, {y})",
                )

    linux_stop = Image.open(TRAY_DIR / "tray-stop-icon.png").convert("RGBA")
    require(linux_stop.size == (LINUX_STOP_TRAY_SIZE, LINUX_STOP_TRAY_SIZE), "tray-stop-icon size")
    stop_raw = linux_stop.tobytes()
    require(
        all(
            stop_raw[i + 3] == 0
            or (stop_raw[i] == 0 and stop_raw[i + 1] == 0 and stop_raw[i + 2] == 0)
            for i in range(0, len(stop_raw), 4)
        ),
        "tray-stop-icon.png: non-black visible pixel",
    )
    require(
        any(stop_raw[i + 3] == 255 for i in range(0, len(stop_raw), 4)),
        "tray-stop-icon.png: missing opaque pixel",
    )

    icns_data = (ICONS_DIR / "macos/icon.icns").read_bytes()
    require(len(icns_data) >= 8 and icns_data[:4] == b"icns", "icon.icns: bad header")
    total_len = struct.unpack_from(">I", icns_data, 4)[0]
    require(total_len == len(icns_data), f"icon.icns: header length {total_len} != {len(icns_data)}")
    pos = 8
    chunks: set[bytes] = set()
    while pos < len(icns_data):
        require(pos + 8 <= len(icns_data), f"icon.icns: truncated chunk at {pos}")
        tag, length = struct.unpack_from(">4sI", icns_data, pos)
        require(length >= 8 and pos + length <= len(icns_data), f"icon.icns: invalid length {length}")
        chunks.add(tag)
        pos += length
    require(pos == len(icns_data), f"icon.icns: trailing bytes at {pos}")
    required_chunks = {
        b"is32",
        b"s8mk",
        b"il32",
        b"l8mk",
        b"ic07",
        b"ic08",
        b"ic09",
        b"ic10",
        b"ic11",
        b"ic12",
        b"ic13",
        b"ic14",
    }
    missing = required_chunks - chunks
    require(not missing, f"icon.icns missing chunks: {sorted(missing)}")

    ico_data = (ICONS_DIR / "icon.ico").read_bytes()
    _, ico_type, ico_count = struct.unpack_from("<HHH", ico_data, 0)
    require(ico_type == 1 and ico_count == 7, f"unexpected ICO header: type={ico_type} count={ico_count}")
    ico_sizes: list[int] = []
    for index in range(ico_count):
        w, h, _, _, _, _, size_bytes, offset = struct.unpack_from("<BBBBHHII", ico_data, 6 + index * 16)
        frame_img = Image.open(io.BytesIO(ico_data[offset : offset + size_bytes]))
        expected_dim = 256 if w == 0 else w
        require(
            frame_img.size == (expected_dim, 256 if h == 0 else h),
            f"icon.ico frame {index}: size mismatch {frame_img.size}",
        )
        ico_sizes.append(frame_img.size[0])
    require(ico_sizes == [16, 24, 32, 48, 64, 128, 256], f"icon.ico sizes: {ico_sizes}")


def main() -> None:
    if not SOURCE_SVG.exists():
        sys.exit(f"missing source SVG: {SOURCE_SVG}")
    generate_app_icons()
    generate_tray_icons()
    verify_outputs()


if __name__ == "__main__":
    main()
