#!/usr/bin/env python3
"""Fan a proof out to every free machine at once, from the laptop.

    fanout.py --pr N [--area auto] [--minis 3] [--device] [--dry-run]

1. Starts the Proof kit workflow for the pull request, which runs every
   hosted row on its own runner in parallel (no mini time).
2. Takes up to --minis free worker minis with `minipick take` (with --device,
   the hub too when it is idle) and gives each one share of the rows that
   need a real Mac: GPU busy on a real Apple GPU and VideoToolbox recording.
   Each mini runs `kit.py --only-rows` on prebuilt binaries against its
   cached main baseline; nothing compiles.
3. Waits for all of them, gives the minis back, and prints one merged table.

Rows run side by side, never one after another. A share no mini could take
makes the result INCOMPLETE (exit 2), never a pass.
"""

import argparse
import concurrent.futures
import json
import re
import os
import shlex
import subprocess
import sys
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import impact  # noqa: E402

GH_REPO = "CapSoftware/Cap"
MINI_ROWS = {
    "playback.gpu-mini": ["playback.reference", "playback.zoom"],
    "recording.mini": ["recording.studio", "recording.instant", "recording.120fps"],
}
REMOTE_REPO = "~/github/Cap"


def log(message):
    print(time.strftime("%H:%M:%S"), message, file=sys.stderr, flush=True)


def pr_files(number, repo):
    """Every file the head changes against its merge base with main, as the
    kit compares it: a stacked pull request includes the changes below it."""
    def git(*args):
        return subprocess.run(["git", "-C", str(repo), *args], check=True, stdout=subprocess.PIPE, text=True).stdout
    head = subprocess.run(["gh", "api", "repos/{}/pulls/{}".format(GH_REPO, number), "--jq", ".head.sha"],
                          check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    git("fetch", "--quiet", "--filter=blob:none", "origin", head, "main")
    base = git("merge-base", head, "origin/main").strip()
    return [line for line in git("diff", "-z", "--name-only", "--no-renames", base, head).split("\0") if line], head, base


def mini_shares(plan, minis, area="auto"):
    rows = []
    for entry in plan["rows"]["kit"]:
        if area not in ("auto", "render") and entry.get("area") != area:
            continue
        if area == "render" and entry.get("area") not in ("export", "playback", "render"):
            continue
        rows.extend(MINI_ROWS.get(entry["id"], []))
    rows = sorted(set(rows))
    if not rows or minis < 1:
        return []
    shares = [[] for _ in range(min(minis, len(rows)))]
    for i, row in enumerate(rows):
        shares[i % len(shares)].append(row)
    return shares


def run_on_mini(owner, rows, args):
    needs = ["mac", "display"]
    if any(r.endswith("120fps") for r in rows):
        needs.append("hz>=120")  # a real 120 Hz panel (the minis since 12-01)
    take = subprocess.run(["minipick", "take", owner, "--needs", ",".join(needs)] + (["--device"] if args.device else []),
                          stdout=subprocess.PIPE, text=True)
    host = take.stdout.strip().splitlines()[-1] if take.returncode == 0 and take.stdout.strip() else None
    if not host:
        return {"rows": rows, "host": None, "code": None, "report": "INCOMPLETE: no mini free for {}".format(", ".join(rows))}
    log("{} took {} for {}".format(owner, host, rows))
    try:
        ref = args.tools_ref
        remote = " && ".join([
            "cd {}".format(REMOTE_REPO),
            "git fetch --quiet origin {} main".format(shlex.quote(ref)),
            # FETCH_HEAD is per worktree: take the tools commit here, by sha.
            "T=$(git rev-parse FETCH_HEAD)",
            "W=$HOME/work/{}".format(owner),
            "git worktree add --force --detach \"$W\" \"$T\" >/dev/null 2>&1 || git -C \"$W\" checkout --quiet --detach \"$T\"",
            "python3 \"$W/scripts/proof/kit.py\" {} --head {} --base {} --only-rows {} --repo {} --machine mini-m4 "
            "--have display,screen-capture --reps {} --out \"$W/report\"; echo \"exit=$?\"; cat \"$W/report/report.md\"".format(
                shlex.quote(args.area), args.head, args.base, shlex.quote(",".join(rows)), REMOTE_REPO, args.reps),
        ])
        result = subprocess.run(["ssh", "-o", "BatchMode=yes", host, "bash -lc " + shlex.quote(remote)],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        found = re.search(r"exit=(\d+)", result.stdout)
        code = int(found.group(1)) if found else 1
        if code == 2:
            code = None
        report = result.stdout.split("exit=", 1)[-1].split("\n", 1)[-1] if "exit=" in result.stdout else result.stdout[-2000:]
        return {"rows": rows, "host": host, "code": code, "report": report}
    finally:
        subprocess.run(["minipick", "done", owner])


def start_hosted(args):
    started = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 5))
    marker = "fanout-" + uuid.uuid4().hex[:12]
    subprocess.run(["gh", "workflow", "run", "proof-kit.yml", "-R", GH_REPO, "--ref", args.tools_ref,
                    "-f", "pr={}".format(args.pr), "-f", "head={}".format(args.head), "-f", "base={}".format(args.base),
                    "-f", "area={}".format(args.area), "-f", "reps={}".format(args.reps),
                    "-f", "marker={}".format(marker)],
                   check=True)
    log("Proof kit workflow started for #{} (hosted rows, {})".format(args.pr, marker))
    return started, marker


def own_run(runs, marker):
    """The dispatched run whose title carries this fan-out's marker."""
    mine = [r for r in runs if r.get("name") == "Proof kit" and (r.get("display_title") or "").endswith(" " + marker)]
    return min(mine, key=lambda r: r["created_at"]) if mine else None


def wait_hosted(args, started, marker, wait_min=120):
    """(code, url) of this fan-out's Proof kit run: 0 pass, 1 fail, None when
    it never appeared or did not finish."""
    deadline = time.time() + wait_min * 60
    run = None
    while time.time() < deadline:
        data = json.loads(subprocess.run(
            ["gh", "api", "repos/{}/actions/runs?event=workflow_dispatch&branch={}&created=>={}"
             "&per_page=50".format(GH_REPO, args.tools_ref, started)],
            stdout=subprocess.PIPE, text=True).stdout or "{}")
        run = own_run(data.get("workflow_runs", []), marker)
        if run and run["status"] == "completed":
            code = {"success": 0, "failure": 1}.get(run["conclusion"])
            return code, run["html_url"]
        time.sleep(60)
    return None, run["html_url"] if run else "no run found"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pr", type=int, required=True)
    parser.add_argument("--area", default="auto")
    parser.add_argument("--minis", type=int, default=3)
    parser.add_argument("--device", action="store_true", help="the hub may take a share when it is idle")
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--tools-ref", default="main", help="branch holding these tools (main once merged)")
    parser.add_argument("--no-hosted", action="store_true")
    parser.add_argument("--repo", default=str(Path(__file__).resolve().parents[2]), help="a Cap clone to plan from")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)

    # One head and base for the plan and every machine, so a push mid-run
    # cannot mix two heads in one verdict.
    files, args.head, args.base = pr_files(args.pr, args.repo)
    plan = impact.ImpactMap.load().plan(files)
    shares = mini_shares(plan, args.minis, args.area)
    log("areas {}; mini shares {}".format(plan["areas"], shares))
    if args.dry_run:
        print(json.dumps({"areas": plan["areas"], "mini_shares": shares, "hosted": not args.no_hosted}, indent=1))
        return 0
    # An explicit area runs even where the map picks nothing, as kit.py does.
    hosted = not args.no_hosted and (args.area != "auto" or bool(plan["areas"]))
    started, marker = start_hosted(args) if hosted else (None, None)
    results = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, len(shares))) as pool:
        futures = [pool.submit(run_on_mini, "proof-{}-{}".format(args.pr, i), share, args) for i, share in enumerate(shares)]
        for future in futures:
            results.append(future.result())
    if hosted:
        code, url = wait_hosted(args, started, marker)
        results.append({"rows": ["hosted rows"], "host": "Proof kit workflow", "code": code,
                        "report": url if code is not None else "INCOMPLETE: " + url})
    failed = any(r["code"] for r in results if r["code"] is not None)
    incomplete = any(r["code"] is None for r in results)
    verdict = "FAIL" if failed else "INCOMPLETE" if incomplete else "PASS"
    print("# {} for #{}\n".format(verdict, args.pr))
    for r in results:
        print("## {} on {}\n\n{}\n".format(", ".join(r["rows"]), r["host"] or "no mini", r["report"]))
    return {"FAIL": 1, "INCOMPLETE": 2}.get(verdict, 0)


if __name__ == "__main__":
    sys.exit(main())
