#!/usr/bin/env python3
"""Key a commit by the build inputs of the release desktop app and cap CLI.

    build_key.py key [--repo DIR] [REV]   print the inputs key of REV (default HEAD)
    build_key.py check [--repo DIR]       fail if Rust code reads files outside the inputs

The key hashes two things:
  - the git object ids of the source paths in build-inputs.txt at the commit,
    so commits that differ only elsewhere (web, docs, other CI) share a build;
  - the contents of the build tools themselves (TOOL_FILES, read from this
    folder, not from the commit), so changing how binaries are built changes
    every key, while a commit from before these tools existed keys the same as
    that commit with the tools added on top (how old commits get built).
Python 3.9 compatible: it runs on the worker minis' system Python.
"""

import argparse
import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
INPUTS_FILE = HERE / "build-inputs.txt"
KEY_SCHEMA = "cap-bin-key v2"
KEY_LENGTH = 20
TOOL_FILES = ("build-inputs.txt", "build_key.py", "stage_binaries.py", "build-release.sh")


def tools_digest():
    digest = hashlib.sha256()
    for name in TOOL_FILES:
        digest.update(name.encode() + b"\n")
        digest.update((HERE / name).read_bytes())
    return digest.hexdigest()


def read_inputs(path=INPUTS_FILE):
    paths = []
    for line in Path(path).read_text().splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            paths.append(line.rstrip("/"))
    return paths


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ).stdout


def resolve_commit(repo, rev):
    return git(repo, "rev-parse", "--verify", rev + "^{commit}").strip()


def inputs_key(repo, rev="HEAD", inputs=None):
    """Return (key, commit sha, the ls-tree lines the key hashes)."""
    inputs = read_inputs() if inputs is None else inputs
    sha = resolve_commit(repo, rev)
    out = git(repo, "ls-tree", "--full-tree", sha, "--", *inputs)
    lines = sorted(line for line in out.splitlines() if line.strip())
    digest = hashlib.sha256()
    digest.update((KEY_SCHEMA + "\n").encode())
    digest.update(("tools " + tools_digest() + "\n").encode())
    for line in lines:
        digest.update((line + "\n").encode())
    return digest.hexdigest()[:KEY_LENGTH], sha, lines


def within(rel, inputs):
    rel = rel.replace(os.sep, "/")
    return any(rel == path or rel.startswith(path + "/") for path in inputs)


INCLUDE_RE = re.compile(r'include_(?:bytes|str)!\s*\(\s*"([^"]+)"\s*\)')
PATH_ATTR_RE = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
CARGO_BUILD_RE = re.compile(r'^\s*build\s*=\s*"([^"]+)"', re.M)
MANIFEST_RE = re.compile(
    r'concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"([^"]+)"'
)
RERUN_RE = re.compile(r'cargo:rerun-if-changed=([^"\\\s]+)')
CARGO_PATH_RE = re.compile(r'\bpath\s*=\s*"([^"]+)"')


def manifest_dir(file, root):
    current = file.parent
    while True:
        if (current / "Cargo.toml").exists():
            return current
        if current == root or current.parent == current:
            return root
        current = current.parent


def references(root, scan_dirs):
    """Yield (source file, referenced path) for every file a build can read."""
    for scan in scan_dirs:
        base = root / scan
        if not base.exists():
            continue
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules", ".git")]
            for name in filenames:
                file = Path(dirpath) / name
                if name.endswith(".rs"):
                    text = file.read_text(errors="replace")
                    for match in INCLUDE_RE.finditer(text):
                        yield file, (file.parent / match.group(1))
                    for match in PATH_ATTR_RE.finditer(text):
                        yield file, (file.parent / match.group(1))
                    for match in MANIFEST_RE.finditer(text):
                        yield file, (manifest_dir(file, root) / match.group(1).lstrip("/"))
                    if name == "build.rs":
                        for match in RERUN_RE.finditer(text):
                            yield file, (manifest_dir(file, root) / match.group(1))
                elif name == "Cargo.toml":
                    manifest = file.read_text(errors="replace")
                    for match in CARGO_PATH_RE.finditer(manifest):
                        yield file, (file.parent / match.group(1))
                    for match in CARGO_BUILD_RE.finditer(manifest):
                        yield file, (file.parent / match.group(1))


def check(root, inputs=None, scan_dirs=None):
    """Return the references that fall inside the repo but outside the inputs."""
    root = Path(root).resolve()
    inputs = read_inputs() if inputs is None else inputs
    scan_dirs = [p for p in inputs if (root / p).is_dir()] if scan_dirs is None else scan_dirs
    problems = []
    for source, target in references(root, scan_dirs):
        resolved = Path(os.path.normpath(str(target)))
        try:
            rel = resolved.relative_to(root).as_posix()
        except ValueError:
            continue
        if rel == "target" or rel.startswith("target/") or "/target/" in rel:
            continue
        # A file that is not in the tree cannot feed a build that compiles.
        if not resolved.exists():
            continue
        if not within(rel, inputs):
            problems.append((source.relative_to(root).as_posix(), rel))
    return sorted(set(problems))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    key_cmd = sub.add_parser("key")
    key_cmd.add_argument("--repo", default=".")
    key_cmd.add_argument("--verbose", action="store_true")
    key_cmd.add_argument("rev", nargs="?", default="HEAD")
    check_cmd = sub.add_parser("check")
    check_cmd.add_argument("--repo", default=".")
    args = parser.parse_args(argv)

    if args.command == "key":
        key, sha, lines = inputs_key(args.repo, args.rev)
        if args.verbose:
            print("commit " + sha, file=sys.stderr)
            for line in lines:
                print("  " + line, file=sys.stderr)
        print(key)
        return 0

    problems = check(args.repo)
    for source, rel in problems:
        print("{}: reads {}, which is not in {}".format(source, rel, INPUTS_FILE.name))
    if problems:
        print("Add the path to scripts/proof/build-inputs.txt so prebuilt binaries rebuild when it changes.")
        return 1
    print("build inputs cover every file the Rust build reads")
    return 0


if __name__ == "__main__":
    sys.exit(main())
