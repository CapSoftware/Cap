#!/usr/bin/env python3
"""Stage a release build's binaries and runtime libraries into one archive.

    stage_binaries.py --target TRIPLE --key KEY --sha SHA --out DIR [--repo .]

Writes DIR/cap-bin.tar.gz and DIR/manifest.json. The archive unpacks to:

    bin/cap-gpui[.exe]   the desktop app
    bin/cap[.exe]        the CLI
    bin/cap-muxer[.exe]  the muxer sidecar
    bin/...              runtime libraries the binaries load from their own folder
    Frameworks/          macOS only: the bundled FFmpeg framework (bin/Frameworks links to it)

which is the layout the binaries resolve their libraries from, the same as the
proof rigs' bin/<build>/ folders. A tar keeps symlinks and exec bits, which an
Actions artifact zip would drop.
"""

import argparse
import datetime
import glob
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

SCHEMA = 1
BINARIES = ("cap-gpui", "cap", "cap-muxer")


def exe(target, name):
    return name + (".exe" if "windows" in target else "")


def binary_sources(repo, target):
    return {
        "cap-gpui": repo / "apps/desktop-gpui/target" / target / "release" / exe(target, "cap-gpui"),
        "cap": repo / "target" / target / "release" / exe(target, "cap"),
        "cap-muxer": repo / "target" / target / "release" / exe(target, "cap-muxer"),
    }


def runtime_libraries(repo, target):
    deps = repo / "target/native-deps"
    if "apple-darwin" in target:
        patterns = [deps / "onnxruntime/lib/libonnxruntime.dylib"]
    elif "windows" in target:
        patterns = [
            repo / "target/ffmpeg/bin/*.dll",
            deps / "dxc/*.dll",
            deps / "onnxruntime/lib/*.dll",
            deps / "vcruntime/*.dll",
        ]
    else:
        patterns = [deps / "lib/*.so*", deps / "onnxruntime/lib/libonnxruntime.so*"]
    found = []
    for pattern in patterns:
        found.extend(sorted(Path(p) for p in glob.glob(str(pattern))))
    return found


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_table(root):
    files, links = {}, {}
    for dirpath, dirnames, filenames in os.walk(root):
        for name in sorted(dirnames + filenames):
            path = Path(dirpath) / name
            rel = path.relative_to(root).as_posix()
            if path.is_symlink():
                links[rel] = os.readlink(path)
            elif path.is_file():
                files[rel] = {"sha256": sha256(path), "size": path.stat().st_size}
    return files, links


def tool_version(*command):
    try:
        return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def relink_absolute(dest, source):
    """Links to absolute paths point at the build machine. A link into the
    copied folder becomes relative; a link elsewhere (the framework's
    Libraries point into native-deps) is replaced by a copy of what it points
    at; a dangling one is dropped."""
    source = Path(source).resolve()
    for dirpath, dirnames, filenames in os.walk(dest):
        for name in dirnames + filenames:
            path = Path(dirpath) / name
            if not path.is_symlink():
                continue
            target = os.readlink(path)
            if not os.path.isabs(target):
                continue
            resolved = Path(target).resolve()
            path.unlink()
            try:
                inside = dest / resolved.relative_to(source)
                os.symlink(os.path.relpath(inside, path.parent), path)
                continue
            except ValueError:
                pass
            if resolved.is_dir():
                shutil.copytree(resolved, path, symlinks=True)
                relink_absolute(path, resolved)
            elif resolved.is_file():
                shutil.copy2(resolved, path)
            else:
                print("dropped dangling link {} -> {}".format(path.relative_to(dest), target))


def stage(repo, target, out):
    repo = Path(repo).resolve()
    stage_dir = out / "stage"
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    bin_dir = stage_dir / "bin"
    bin_dir.mkdir(parents=True)

    missing = []
    for name, source in binary_sources(repo, target).items():
        if not source.is_file():
            missing.append(str(source))
            continue
        shutil.copy2(source, bin_dir / source.name)
    if missing:
        raise SystemExit("missing built binaries: " + ", ".join(missing))

    for library in runtime_libraries(repo, target):
        shutil.copy2(library.resolve(), bin_dir / library.name)

    if "apple-darwin" in target:
        framework = repo / "target/Frameworks/Spacedrive.framework"
        if not framework.is_dir():
            raise SystemExit("missing " + str(framework) + "; run node scripts/setup.js first")
        dest = stage_dir / "Frameworks/Spacedrive.framework"
        shutil.copytree(framework, dest, symlinks=True)
        relink_absolute(dest, framework)
        os.symlink("../Frameworks", bin_dir / "Frameworks")
    # The app finds its bundled music, wallpapers and fonts beside itself
    # (bin/assets) when it is not inside an installed app.
    assets = repo / "apps/desktop-gpui/assets"
    if assets.is_dir():
        shutil.copytree(assets, bin_dir / "assets", symlinks=True)
    return stage_dir


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--target", required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--sha", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--repo", default=".")
    args = parser.parse_args(argv)

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    stage_dir = stage(args.repo, args.target, out)
    files, links = file_table(stage_dir)

    manifest = {
        "schema": SCHEMA,
        "key": args.key,
        "sha": args.sha,
        "target": args.target,
        "profile": "release",
        "built_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "builder": {
            "run_id": os.environ.get("GITHUB_RUN_ID"),
            "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
            "runner": os.environ.get("RUNNER_NAME"),
            "os": platform.platform(),
            "rustc_cli": tool_version("rustc", "+1.88.0", "-V"),
            "rustc_app": tool_version("rustc", "+1.95.0", "-V"),
        },
        "files": files,
        "links": links,
    }
    (stage_dir / "manifest.json").write_text(json.dumps(manifest, indent=1, sort_keys=True) + "\n")
    shutil.copy2(stage_dir / "manifest.json", out / "manifest.json")

    archive = out / "cap-bin.tar.gz"
    with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
        for entry in sorted(stage_dir.iterdir()):
            tar.add(entry, arcname=entry.name)
    shutil.rmtree(stage_dir)

    total = sum(f["size"] for f in files.values())
    print("staged {} files ({:.1f} MB) into {} ({:.1f} MB)".format(
        len(files), total / 1e6, archive, archive.stat().st_size / 1e6))
    return 0


if __name__ == "__main__":
    sys.exit(main())
