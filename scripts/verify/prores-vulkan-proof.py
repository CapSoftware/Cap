#!/usr/bin/env python3
import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time
from fractions import Fraction

CPU = "prores_ks"
VULKAN = "prores_ks_vulkan"
PIXELS = "yuva444p10le"


def command(args, **kwargs):
    result = subprocess.run(args, capture_output=True, timeout=300, **kwargs)
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors="replace").strip()[-4000:])
    return result.stdout


def cpu_seconds():
    import resource

    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def verify_video_metadata(probe_output, config, frames):
    try:
        metadata = json.loads(probe_output)["streams"][0]
        codec = metadata["codec_name"]
        tag = metadata["codec_tag_string"]
        pixel_format = metadata["pix_fmt"]
        size = f'{int(str(metadata["width"]))}x{int(str(metadata["height"]))}'
        decoded_frames = int(str(metadata["nb_read_frames"]))
        fps = Fraction(str(metadata["avg_frame_rate"]))
        duration = int(str(metadata["duration_ts"])) * Fraction(str(metadata["time_base"]))
    except (IndexError, KeyError, TypeError, ValueError, ZeroDivisionError) as error:
        raise RuntimeError(f"invalid ffprobe video metadata ({error}): {probe_output[:1000]!r}") from error
    if (
        codec != "prores" or tag != "ap4h"
        or not isinstance(pixel_format, str) or not pixel_format.startswith("yuva444p")
        or size != config.size or decoded_frames != frames or fps != config.fps
        or duration != Fraction(frames, config.fps)
    ):
        raise RuntimeError(f"unexpected ffprobe MOV output: {metadata}")


def encode(config, encoder, frames):
    vulkan = encoder == VULKAN
    device = [
        "-init_hw_device", f"vulkan=cap:{config.device}",
        "-filter_hw_device", "cap",
    ] if vulkan else []
    filters = ["-vf", "hwupload"] if vulkan else []
    fixture = (
        f"testsrc2=size={config.size}:rate={config.fps},format={PIXELS},"
        "lutyuv=a=val/2"
    )
    fd = os.memfd_create("cap-prores-proof", os.MFD_CLOEXEC)
    path = f"/proc/self/fd/{fd}"
    try:
        ffmpeg = [
            config.ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
            *device, "-f", "lavfi", "-i", fixture, "-frames:v", str(frames),
            "-an", *filters, "-c:v", encoder, "-profile:v", "4", "-alpha_bits", "16",
            "-pix_fmt", "vulkan" if vulkan else PIXELS,
            "-colorspace", "bt709", "-color_range", "tv", "-f", "mov", path,
        ]
        start_cpu = cpu_seconds()
        started = time.perf_counter()
        command(ffmpeg, pass_fds=(fd,))
        result = {
            "wall_seconds": time.perf_counter() - started,
            "cpu_seconds": cpu_seconds() - start_cpu,
            "mov_bytes": os.fstat(fd).st_size,
        }
        probe_output = command([
            config.ffprobe, "-v", "error", "-count_frames", "-select_streams", "v:0",
            "-show_entries", "stream=codec_name,codec_tag_string,pix_fmt,width,height,nb_read_frames,avg_frame_rate,duration_ts,time_base",
            "-of", "json", path,
        ], pass_fds=(fd,))
        verify_video_metadata(probe_output, config, frames)
        alpha = command([
            config.ffmpeg, "-nostdin", "-v", "error", "-i", path, "-frames:v", "1",
            "-vf", "alphaextract,scale=1:1,format=gray16le", "-f", "rawvideo", "pipe:1",
        ], pass_fds=(fd,))
        alpha_value = int.from_bytes(alpha, "little")
        if len(alpha) != 2 or abs(alpha_value - 32800) > 256:
            raise RuntimeError(f"expected half-transparent alpha, got {alpha_value}")
        return result
    finally:
        os.close(fd)


def main():
    parser = argparse.ArgumentParser(description="Linux-only FFmpeg ProRes 4444 A/B proof; not a Cap export option.")
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--ffprobe", default="ffprobe")
    parser.add_argument("--size", default="1920x1080")
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--frames", type=int, default=90)
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--device", default="0", help="FFmpeg Vulkan device index or name substring")
    parser.add_argument("--vulkan", action="store_true", help="try external FFmpeg prores_ks_vulkan; otherwise CPU only")
    parser.add_argument("--require-vulkan", action="store_true", help="activate Vulkan and fail if it cannot prove an output")
    cfg = parser.parse_args()
    if sys.platform != "linux":
        parser.error("this proof uses Linux memfd")
    if not re.fullmatch(r"[1-9]\d{0,3}x[1-9]\d{0,3}", cfg.size):
        parser.error("--size must be WIDTHxHEIGHT")
    width, height = map(int, cfg.size.split("x"))
    if not (16 <= width <= 7680 and 16 <= height <= 4320 and width % 2 == height % 2 == 0):
        parser.error("use even dimensions from 16x16 through 7680x4320")
    if min(cfg.fps, cfg.frames, cfg.pairs) < 1:
        parser.error("--fps, --frames and --pairs must be positive")

    version = command([cfg.ffmpeg, "-version"]).decode().splitlines()[0]
    samples = {CPU: []}
    encode(cfg, CPU, min(cfg.frames, 3))
    vulkan = {"status": "not_requested"}
    if cfg.vulkan or cfg.require_vulkan:
        listing = command([cfg.ffmpeg, "-hide_banner", "-encoders"]).decode()
        if not any(row.split()[1:2] == [VULKAN] for row in listing.splitlines()):
            vulkan = {"status": "cpu_fallback", "reason": f"{VULKAN} not compiled into selected FFmpeg"}
        else:
            try:
                encode(cfg, VULKAN, min(cfg.frames, 3))
                samples[VULKAN] = []
                vulkan = {"status": "verified", "device_selector": cfg.device, "physical_gpu_verified": False}
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                vulkan = {"status": "cpu_fallback", "reason": str(error)}

    for pair in range(cfg.pairs):
        for encoder in (tuple(samples) if pair % 2 == 0 else tuple(reversed(samples))):
            try:
                samples[encoder].append(encode(cfg, encoder, cfg.frames))
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                if encoder == CPU:
                    raise
                del samples[VULKAN]
                vulkan = {"status": "cpu_fallback", "reason": str(error)}
    medians = {
        encoder: {metric: statistics.median(row[metric] for row in rows) for metric in rows[0]}
        for encoder, rows in samples.items()
    }
    print(json.dumps({
        "ffmpeg": version, "size": cfg.size, "fps": cfg.fps, "frames": cfg.frames,
        "scope": "synthetic lavfi, upload when requested, ProRes 4444 encode, memory-backed MOV mux",
        "vulkan": vulkan, "samples": samples, "medians": medians,
    }, indent=2))
    return int(cfg.require_vulkan and vulkan["status"] != "verified")


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (RuntimeError, ValueError, OSError, subprocess.TimeoutExpired) as error:
        raise SystemExit(f"ProRes proof failed: {error}")
