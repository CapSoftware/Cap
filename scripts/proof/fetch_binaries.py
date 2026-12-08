#!/usr/bin/env python3
"""Fetch and verify the prebuilt release binaries for a commit.

    fetch_binaries.py REV [--target TRIPLE] [--dest DIR] [--repo DIR]
                          [--build-if-missing | --wait] [--wait-min N] [--no-smoke]
    fetch_binaries.py --await-keys KEY [KEY ...] [--target TRIPLE] [--wait-min N]
    fetch_binaries.py --find ARTIFACT [--from-workflows FILES] [--no-pr]

REV is any commit, tag or branch of the Cap repository. The binaries come from
the Prebuilt binaries workflow (.github/workflows/prebuilt-binaries.yml), which
keys each build by its inputs (build_key.py), so REV can be any commit: a web
or docs commit maps to the last build with the same desktop sources.

The last line of output is the folder holding bin/ (and Frameworks/ on macOS).
Exit codes: 0 ok, 2 bad arguments or verify failure, 3 no build for REV.

Needs git (a Cap clone, default: the one holding this script) and an
authenticated gh. --build-if-missing pushes REV with these tools on top to
prebuilt/auto/<sha>-<time> (needs push rights) and waits for that build (one
artifact check a minute). --await-keys downloads nothing: it waits until a
build exists for every inputs key, and gives up after three checks in a row
with no Prebuilt binaries run planning or building a missing key.
"""

import argparse
import contextlib
import hashlib
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import unicodedata
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import build_key  # noqa: E402

GH_REPO = os.environ.get("CAP_GH_REPO", "CapSoftware/Cap")
WORKFLOW = "prebuilt-binaries.yml"
WORKFLOW_NAME = "Prebuilt binaries"
TARGET_ALIASES = {
    "macos": "aarch64-apple-darwin",
    "windows": "x86_64-pc-windows-msvc",
    "linux": "x86_64-unknown-linux-gnu",
}


def log(message):
    print(message, file=sys.stderr, flush=True)


def host_target():
    machine = platform.machine().lower()
    if sys.platform == "darwin":
        return "aarch64-apple-darwin" if machine in ("arm64", "aarch64") else "x86_64-apple-darwin"
    if sys.platform.startswith("win"):
        return "x86_64-pc-windows-msvc"
    return "x86_64-unknown-linux-gnu"


def short_target(target):
    for short, triple in TARGET_ALIASES.items():
        if triple == target:
            return short
    return target


def artifact_name(key, target):
    return "cap-bin-{}-{}".format(key, target)


def gh_json(*args):
    out = subprocess.run(["gh", *args], check=True, stdout=subprocess.PIPE, text=True).stdout
    return json.loads(out) if out.strip() else None


BUILD_WORKFLOWS = (".github/workflows/" + WORKFLOW,)
_runs = {}


def run_info(run_id):
    # Only answers are kept: a failed lookup is asked again on the next poll.
    if run_id not in _runs:
        try:
            run = gh_json("api", "repos/{}/actions/runs/{}".format(GH_REPO, run_id))
        except subprocess.CalledProcessError:
            return {}
        if not run:
            return {}
        _runs[run_id] = run
    return _runs[run_id]


def run_trusted(origin, run, workflows, allow_pr=True, branches=None):
    """origin is an artifact's workflow_run, run that run's details. Trusted
    only when this repository's own branch ran one of workflows: a fork's
    run, or any other workflow, can upload the same name. With branches, only
    runs on those branches count (main's baselines come from main)."""
    if not origin.get("id") or origin.get("head_repository_id") != origin.get("repository_id"):
        return False
    if run.get("path", "").split("@")[0] not in workflows:
        return False
    if branches is not None and run.get("head_branch") not in branches:
        return False
    return allow_pr or run.get("event") != "pull_request"


def trusted(artifact, workflows, allow_pr=True, branches=None):
    origin = artifact.get("workflow_run") or {}
    if not origin.get("id") or origin.get("head_repository_id") != origin.get("repository_id"):
        return False
    return run_trusted(origin, run_info(origin["id"]), workflows, allow_pr, branches)


# A commit on main is fetched only from a build run on main, which runs
# main's own workflow and tools on a commit already on main. Anything else (a
# pull request's head) may come from that branch's own runs.
MAIN_RUNS = {"allow_pr": False, "branches": ("main",)}


def is_main_commit(repo, sha):
    # A shallow checkout cannot answer ancestry: fetch the history first.
    shallow = subprocess.run(["git", "-C", str(repo), "rev-parse", "--is-shallow-repository"],
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout.strip() == "true"
    fetch = ["git", "-C", str(repo), "fetch", "--quiet", "--filter=blob:none"] + (["--unshallow"] if shallow else [])
    subprocess.run(fetch + ["origin", "main"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return subprocess.run(["git", "-C", str(repo), "merge-base", "--is-ancestor", sha, "origin/main"],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def main_tools_key(repo, sha):
    """The inputs key main's own build tools give sha: a commit on main is
    built on main with main's tools, whatever tools the caller has."""
    archive = subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", "origin/main", "scripts/proof"],
                             check=True, stdout=subprocess.PIPE).stdout
    with tempfile.TemporaryDirectory() as tools:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(tools)
        return subprocess.run([sys.executable, str(Path(tools) / "scripts" / "proof" / "build_key.py"), "key",
                               "--repo", str(repo), sha], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def key_for(repo, sha, on_main=None):
    """(inputs key, on main) for sha: main's tools for a commit on main."""
    if on_main is None:
        on_main = is_main_commit(repo, sha)
    return (main_tools_key(repo, sha) if on_main else build_key.inputs_key(repo, sha)[0]), on_main


def find_artifact(name, workflows=BUILD_WORKFLOWS, allow_pr=True, pages=5, branches=None):
    # Newest first, through enough pages that uploads by others cannot bury
    # a trusted one.
    for page in range(1, pages + 1):
        try:
            data = gh_json("api", "repos/{}/actions/artifacts?name={}&per_page=100&page={}".format(GH_REPO, name, page))
        except subprocess.CalledProcessError:
            # Unreachable (offline, rate limited) reads as not built: callers
            # wait, measure again or report it, never trust a guess.
            log("could not list artifacts named {}".format(name))
            return None
        found = (data or {}).get("artifacts", [])
        live = sorted((a for a in found if not a.get("expired")), key=lambda a: a.get("created_at", ""), reverse=True)
        for artifact in live:
            if trusted(artifact, workflows, allow_pr, branches):
                return artifact
        if len(found) < 100:
            break
    return None


def ensure_commit(repo, rev):
    try:
        return build_key.resolve_commit(repo, rev)
    except subprocess.CalledProcessError:
        pass
    log("fetching {} into {}".format(rev, repo))
    subprocess.run(["git", "-C", str(repo), "fetch", "--quiet", "--filter=blob:none", "origin", rev], check=True)
    return build_key.resolve_commit(repo, "FETCH_HEAD")


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_tree(root, manifest):
    problems = []
    for rel, info in manifest["files"].items():
        path = root / rel
        if not path.is_file():
            problems.append("missing " + rel)
        elif path.stat().st_size != info["size"] or sha256(path) != info["sha256"]:
            problems.append("hash mismatch " + rel)
    for rel, link in manifest.get("links", {}).items():
        if os.path.isabs(link):
            continue
        path = root / rel
        if not path.is_symlink() or os.readlink(path) != link:
            problems.append("link mismatch " + rel)
    return problems


def macos_unresolved_libraries(binary):
    load = subprocess.run(["otool", "-l", str(binary)], check=True, stdout=subprocess.PIPE, text=True).stdout
    rpaths = re.findall(r"cmd LC_RPATH\n\s+cmdsize \d+\n\s+path (\S+)", load)
    exe_dir = str(binary.parent)

    def expand(path):
        return path.replace("@executable_path", exe_dir).replace("@loader_path", exe_dir)

    deps = subprocess.run(["otool", "-L", str(binary)], check=True, stdout=subprocess.PIPE, text=True).stdout
    missing = []
    for line in deps.splitlines()[1:]:
        dep = line.strip().split(" (")[0]
        if dep.startswith("@rpath/"):
            tail = dep[len("@rpath/"):]
            if not any(os.path.exists(os.path.join(expand(r), tail)) for r in rpaths):
                missing.append(dep)
        elif dep.startswith(("@executable_path/", "@loader_path/")):
            if not os.path.exists(expand(dep)):
                missing.append(dep)
    return missing


def smoke(root, target):
    if target != host_target():
        log("smoke skipped: {} binaries on a {} host".format(target, host_target()))
        return []
    bin_dir = root / "bin"
    problems = []
    if sys.platform == "darwin":
        for name in ("cap-gpui", "cap", "cap-muxer"):
            for dep in macos_unresolved_libraries(bin_dir / name):
                problems.append("{} cannot load {}".format(name, dep))
    env = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "GITHUB_TOKEN")}
    if sys.platform.startswith("linux"):
        env["LD_LIBRARY_PATH"] = str(bin_dir) + os.pathsep + env.get("LD_LIBRARY_PATH", "")
    cli = bin_dir / ("cap.exe" if "windows" in target else "cap")
    result = subprocess.run([str(cli), "--version"], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
    if result.returncode != 0:
        problems.append("cap --version exited {}: {}".format(result.returncode, result.stdout.strip()[-400:]))
    else:
        log("cap --version: " + result.stdout.strip())
    return problems


def download(artifact, dest_dir):
    """Artifact storage throttles bursts (HTTP 503 "Egress is over the
    account limit" when several runners fetch at once): retry with backoff."""
    run_id = artifact["workflow_run"]["id"]
    for attempt, pause in enumerate((20, 60, 120, 0)):
        result = subprocess.run(
            ["gh", "run", "download", str(run_id), "-R", GH_REPO, "-n", artifact["name"], "-D", str(dest_dir)])
        if result.returncode == 0:
            return
        if not pause:
            break
        log("download failed (attempt {}); retrying in {} s".format(attempt + 1, pause))
        shutil.rmtree(dest_dir, ignore_errors=True)
        time.sleep(pause)
    raise SystemExit("could not download {}".format(artifact["name"]))


def request_build(repo, sha, target, on_main=False):
    """Build a commit no pull request built. A commit on main is built by the
    Prebuilt binaries workflow dispatched on main (the only builds main's
    commits are fetched from). Any other commit is pushed with these tools on
    top to prebuilt/auto/<sha>-<time>, which keys the same as the commit.
    Returns what was requested, or None."""
    if short_target(target) != "macos":
        log("on-demand builds are macOS only; add the prebuilt-all-targets label to a pull request for {}".format(short_target(target)))
        return None
    if on_main:
        try:
            subprocess.run(["gh", "workflow", "run", WORKFLOW, "-R", GH_REPO, "--ref", "main", "-f", "sha=" + sha], check=True)
        except (OSError, subprocess.CalledProcessError) as error:
            log("could not dispatch the build of {} on main ({})".format(sha[:10], error))
            return None
        log("dispatched {} on main for {}".format(WORKFLOW, sha[:10]))
        return sha
    root = HERE.parents[1]
    files = [p for p in HERE.rglob("*") if p.is_file() and "__pycache__" not in p.parts]
    files.append(root / ".github" / "workflows" / WORKFLOW)
    env = dict(os.environ, GIT_INDEX_FILE=str(Path(tempfile.mkdtemp(prefix="cap-bin-index-")) / "index"))
    try:
        def git(*args, **kw):
            return subprocess.run(["git", "-C", str(repo), *args], check=True, stdout=subprocess.PIPE, text=True,
                                  env=env, **kw).stdout.strip()
        git("read-tree", sha)
        for path in files:
            blob = git("hash-object", "-w", str(path))
            mode = "100755" if os.access(str(path), os.X_OK) else "100644"
            git("update-index", "--add", "--cacheinfo", "{},{},{}".format(mode, blob, path.relative_to(root).as_posix()))
        tree = git("write-tree")
        commit = git("commit-tree", tree, "-p", sha, "-m", "prebuilt: {} with the build tools".format(sha[:10]))
        branch = "prebuilt/auto/{}-{}".format(sha[:12], time.strftime("%Y%m%d%H%M%S", time.gmtime()))
        git("push", "--quiet", "origin", "{}:refs/heads/{}".format(commit, branch))
        log("pushed {} to {} for a build".format(commit[:10], branch))
        return commit
    except subprocess.CalledProcessError as error:
        log("could not push a build request ({}); a build must run some other way".format(error))
        return None


def build_running(sha):
    # By workflow name across the repository's runs: a lookup by file name
    # only finds workflows that are on the default branch.
    for status in ("in_progress", "queued", "pending", "waiting", "requested"):
        data = gh_json("api", "repos/{}/actions/runs?head_sha={}&status={}&per_page=20".format(GH_REPO, sha, status))
        if any(run.get("name") == WORKFLOW_NAME for run in (data or {}).get("workflow_runs", [])):
            return True
    return False


def build_in_flight(keys, target):
    """True while a Prebuilt binaries run is planning (its keys are not known
    yet) or building one of keys for target."""
    wanted = {"Release binaries ({}, {})".format(short_target(target), key) for key in keys}
    ids = set()
    for status in ("in_progress", "queued", "pending", "waiting", "requested"):
        data = gh_json("api", "repos/{}/actions/runs?status={}&per_page=100".format(GH_REPO, status))
        ids |= {run["id"] for run in (data or {}).get("workflow_runs", []) if run.get("name") == WORKFLOW_NAME}
    for run_id in sorted(ids):
        data = gh_json("api", "repos/{}/actions/runs/{}/jobs?per_page=100".format(GH_REPO, run_id))
        for job in (data or {}).get("jobs", []):
            if job.get("conclusion") in ("failure", "cancelled"):
                continue
            if job.get("name") in wanted or (job.get("name") == "Plan" and job.get("status") != "completed"):
                return True
    return False


def await_step(missing, in_flight, idle, out_of_time, idle_limit=3):
    """One poll of --await-keys: ("ready" | "wait" | "idle" | "late", idle).
    "idle" means nothing has been building a missing key for idle_limit polls."""
    if not missing:
        return "ready", 0
    idle = 0 if in_flight else idle + 1
    if idle >= idle_limit:
        return "idle", idle
    if out_of_time:
        return "late", idle
    return "wait", idle


def await_keys(keys, target, wait_min, main_keys=()):
    deadline = time.time() + wait_min * 60
    idle = 0
    while True:
        missing = [key for key in keys
                   if find_artifact(artifact_name(key, target), **(MAIN_RUNS if key in main_keys else {})) is None]
        step, idle = await_step(missing, bool(missing) and build_in_flight(missing, target), idle,
                                time.time() >= deadline)
        if step == "ready":
            log("builds ready for {}".format(", ".join(keys)))
            return 0
        if step == "idle":
            log("no build exists or is running for {}: label the pull request proof-kit (its head), or run "
                "fetch_binaries.py --build-if-missing <sha> for each commit".format(", ".join(missing)))
            return 3
        if step == "late":
            log("not built within {} min: {}".format(wait_min, ", ".join(missing)))
            return 3
        log("waiting for {}".format(", ".join(missing)))
        time.sleep(60)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("rev", nargs="?")
    parser.add_argument("--await-keys", nargs="+", metavar="KEY", help="wait for builds of these inputs keys; download nothing")
    parser.add_argument("--find", metavar="ARTIFACT", help="print the run that made ARTIFACT, or nothing")
    parser.add_argument("--from-workflows", default=",".join(BUILD_WORKFLOWS),
                        help="with --find: comma-separated workflow files that may have made it")
    parser.add_argument("--no-pr", action="store_true", help="with --find: not from a pull request run")
    parser.add_argument("--main-only", action="store_true", help="with --find: only from a run on main")
    parser.add_argument("--main-keys", nargs="*", default=[], metavar="KEY",
                        help="with --await-keys: keys of commits on main, accepted only from runs on main")
    parser.add_argument("--target", default=None, help="triple or macos/windows/linux (default: this host)")
    parser.add_argument("--dest", default=os.environ.get("CAP_BIN_DIR", str(Path.home() / "cap-bin")))
    parser.add_argument("--repo", default=str(Path(__file__).resolve().parents[2]))
    parser.add_argument("--build-if-missing", action="store_true", help="request the build when there is none, then wait")
    parser.add_argument("--wait", action="store_true", help="wait for a build already running (for example a push's own)")
    parser.add_argument("--wait-min", type=int, default=60)
    parser.add_argument("--no-smoke", action="store_true")
    args = parser.parse_args(argv)

    target = TARGET_ALIASES.get(args.target, args.target) if args.target else host_target()
    if args.find:
        artifact = find_artifact(args.find, tuple(args.from_workflows.split(",")), allow_pr=not args.no_pr,
                                 branches=("main",) if args.main_only else None)
        print(artifact["workflow_run"]["id"] if artifact else "")
        return 0
    if args.await_keys:
        return await_keys(args.await_keys, target, args.wait_min, main_keys=set(args.main_keys))
    if not args.rev:
        parser.error("give REV or --await-keys")
    repo = Path(args.repo)
    sha = ensure_commit(repo, args.rev)
    key, on_main = key_for(repo, sha)
    name = artifact_name(key, target)
    out = Path(args.dest) / "{}-{}".format(key, target)
    trust = MAIN_RUNS if on_main else {}
    log("{} {} -> inputs key {}{}".format(args.rev, sha[:10], key, " (on main: main's builds only)" if on_main else ""))

    Path(args.dest).mkdir(parents=True, exist_ok=True)
    with entry_lock(out):
        if check_cached(out, key, target, args.no_smoke, on_main):
            print(out)
            return 0
        artifact = find_artifact(name, **trust)
        if artifact is None and (args.build_if_missing or args.wait):
            # Only wait for a build that exists: one requested now or one already
            # running for this commit (after a key change nothing else would come).
            requested = request_build(Path(args.repo), sha, target, on_main) if args.build_if_missing else None
            # By key, too: a labeled pull request builds its merge base, and a
            # prebuilt/auto request builds a commit, under another run's sha.
            if requested or build_running(sha) or build_in_flight([key], target):
                # Gives up once nothing is building this key, not at the deadline.
                if await_keys([key], target, args.wait_min, main_keys={key} if on_main else ()) == 0:
                    artifact = find_artifact(name, **trust)
            else:
                log("no build of {} is running for {}".format(name, sha[:10]))
        if artifact is None:
            log("no prebuilt binaries named {}; rerun with --build-if-missing".format(name))
            return 3
        code = install(artifact, out, key, target, args, on_main)
        if code:
            return code
    print(out)
    return 0


@contextlib.contextmanager
def entry_lock(out, timeout_s=3600):
    """One fetch per cache entry at a time, so a second fetch never replaces a
    folder the first one has handed to a caller."""
    lock = out.with_name(out.name + ".lock")
    deadline = time.time() + timeout_s
    while True:
        try:
            lock.mkdir()
            break
        except FileExistsError:
            try:
                age = time.time() - lock.stat().st_mtime
            except FileNotFoundError:
                continue
            if age > timeout_s:
                shutil.rmtree(lock, ignore_errors=True)
                continue
            if time.time() > deadline:
                raise SystemExit("timed out waiting for " + str(lock))
            time.sleep(2)
    try:
        yield
    finally:
        shutil.rmtree(lock, ignore_errors=True)


def built_on_main(out):
    marker = Path(out) / ".from-main"
    return marker.is_file() and marker.read_text().strip() == "yes"


def check_cached(out, key, target, no_smoke, on_main=False):
    if not (out / "manifest.json").is_file():
        return False
    # A copy fetched from any run never stands in for one only main may build.
    if on_main and not built_on_main(out):
        log("cached copy was not built on main; fetching again")
        shutil.rmtree(out)
        return False
    manifest = json.loads((out / "manifest.json").read_text())
    if manifest.get("key") != key or manifest.get("target") != target:
        problems = ["cached manifest is for {} {}".format(manifest.get("key"), manifest.get("target"))]
    else:
        problems = verify_tree(out, manifest)
        if not problems and not no_smoke:
            problems = smoke(out, target)
    if not problems:
        log("cached and verified: " + str(out))
        return True
    log("cached copy failed verification ({}); fetching again".format(problems[0]))
    shutil.rmtree(out)
    return False


def unsafe_member(member):
    name = member.name
    if name.startswith("/") or ".." in Path(name).parts:
        return "path " + name
    if member.issym() or member.islnk():
        target = member.linkname
        if os.path.isabs(target):
            return "absolute link {} -> {}".format(name, target)
        base = Path(name).parent if member.issym() else Path(".")
        if ".." in Path(os.path.normpath(str(base / target))).parts:
            return "link outside the folder {} -> {}".format(name, target)
    return None


def fold(path):
    """A name as a case- and normalization-insensitive filesystem (APFS) sees it."""
    return unicodedata.normalize("NFD", path).casefold()


def resolve_in_archive(parts, links, depth=0):
    """Walk parts from the archive root the way the filesystem will after
    extraction, following the archive's own symlinks. None when the walk
    leaves the root, loops, or meets an absolute link."""
    if depth > 40:
        return None
    out = []
    for part in parts:
        if part in ("", "."):
            continue
        if part == "..":
            if not out:
                return None
            out.pop()
            continue
        out.append(part)
        target = links.get(fold("/".join(out)))
        if target is not None:
            if os.path.isabs(target):
                return None
            out = resolve_in_archive(out[:-1] + list(Path(target).parts), links, depth + 1)
            if out is None:
                return None
    return out


def resolves_to_itself(parts, links):
    resolved = resolve_in_archive(parts, links)
    return resolved is not None and [fold(p) for p in resolved] == [fold(p) for p in parts if p not in ("", ".")]


def unsafe_members(members):
    """unsafe_member for each entry, then every link resolved through the
    archive's other links: a chain can climb out one hop at a time."""
    links = {fold("/".join(Path(m.name).parts)): m.linkname for m in members if m.issym()}
    seen = {}
    for member in members:
        # A repeated name would swap what an earlier entry made; staging never
        # writes one.
        name = "/".join(Path(member.name).parts)
        if fold(name) in seen:
            return "repeated or colliding name {} and {}".format(seen[fold(name)], name)
        seen[fold(name)] = name
        problem = unsafe_member(member)
        if problem:
            return problem
        parts = list(Path(member.name).parts)
        if not resolves_to_itself(parts[:-1], links):
            return "path through a link " + member.name
        if member.issym() and resolve_in_archive(parts[:-1] + list(Path(member.linkname).parts), links) is None:
            return "link leaves the folder {} -> {}".format(member.name, member.linkname)
        if member.islnk():
            target = list(Path(member.linkname).parts)
            if ".." in target or not resolves_to_itself(target, links):
                return "hard link through a link or upward {} -> {}".format(member.name, member.linkname)
    return None


def extract_safely(tar, members, tree):
    """Extract one member at a time, checking each against the filesystem as
    it now is: whatever the name checks miss, nothing is written or linked
    outside tree. Returns a problem or None."""
    os.makedirs(str(tree), exist_ok=True)
    root = os.path.realpath(str(tree))

    def inside(path):
        real = os.path.realpath(path)
        return real == root or real.startswith(root + os.sep)

    for member in members:
        dest = os.path.join(root, member.name)
        if os.path.lexists(dest):
            return "entry would replace one already extracted " + member.name
        if not inside(os.path.dirname(dest)):
            return "path leaves the folder " + member.name
        if member.issym() and not inside(os.path.join(os.path.dirname(dest), member.linkname)):
            return "link leaves the folder {} -> {}".format(member.name, member.linkname)
        if member.islnk() and not inside(os.path.join(root, member.linkname)):
            return "hard link leaves the folder {} -> {}".format(member.name, member.linkname)
        if hasattr(tarfile, "data_filter"):
            tar.extract(member, root, filter="data")
        else:
            tar.extract(member, root)
    # A link made early can point through one made later.
    for folder, dirs, files in os.walk(root):
        for name in dirs + files:
            path = os.path.join(folder, name)
            if os.path.islink(path) and not inside(path):
                return "link leaves the folder " + os.path.relpath(path, root)
    return None


def install(artifact, out, key, target, args, on_main=False):
    work = Path(tempfile.mkdtemp(prefix=".fetch-", dir=args.dest))
    try:
        started = time.time()
        download(artifact, work / "zip")
        manifest = json.loads((work / "zip" / "manifest.json").read_text())
        if manifest.get("key") != key or manifest.get("target") != target:
            log("artifact manifest is for {} {}, expected {} {}".format(
                manifest.get("key"), manifest.get("target"), key, target))
            return 2
        tree = work / "tree"
        with tarfile.open(work / "zip" / "cap-bin.tar.gz") as tar:
            members = tar.getmembers()
            problem = unsafe_members(members)
            if problem:
                log("refusing archive: " + problem)
                return 2
            problem = extract_safely(tar, members, tree)
            if problem:
                log("refusing archive: " + problem)
                return 2
        problems = verify_tree(tree, manifest)
        # A tree that failed its hashes is never run.
        if not problems and not args.no_smoke:
            problems = smoke(tree, target)
        if problems:
            for problem in problems:
                log("verify: " + problem)
            return 2
        shutil.copy2(work / "zip" / "manifest.json", tree / "manifest.json")
        (tree / ".from-main").write_text("yes\n" if on_main else "no\n")
        if out.exists():
            shutil.rmtree(out)
        tree.rename(out)
        log("fetched {} (built from {} in run {}) in {:.0f} s".format(
            artifact["name"], manifest["sha"][:10], manifest["builder"].get("run_id"), time.time() - started))
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
