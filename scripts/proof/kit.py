#!/usr/bin/env python3
"""One-command proof for a change, per area or picked from the diff.

    kit.py AREA --pr N              prove pull request N's head against its merge base
    kit.py AREA --head REV [--base REV]
    AREA = auto | export | playback | recording | render | notes

auto runs every area the impact map (impact-map.json) picks for the change.
render = export + playback (anything that changes what a frame looks like).

What it does, in order:
 1. resolves the head and its merge base with main;
 2. fetches both release builds (fetch_binaries.py, building on demand);
 3. loads the stored main baseline for the base's inputs key on this machine
    (the Proof baseline workflow's artifact, or this machine's own cache);
    with none, it measures one now and caches it for the next proof;
 4. runs the area's rows: a few control reps of the base check the machine
    still matches the baseline, then the head; a drifted machine measures the
    base again beside the head (proof.py compare);
 5. for notes, reads the change's own scripted-meeting runs
    (meetings-reliability.yml) against main's stored Notes rows;
 6. writes report.md (PASS/FAIL table with numbers) and report.json.

Rows this machine cannot run are listed as NOT RUN with the machine they need.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fetch_binaries  # noqa: E402
import fixtures  # noqa: E402
import impact  # noqa: E402
import measure  # noqa: E402

GH_REPO = os.environ.get("CAP_GH_REPO", "CapSoftware/Cap")
PROOF_ROWS = {
    "export": ["export.reference", "export.zoom", "export.edited"],
    "playback": ["playback.reference", "playback.zoom"],
    "recording": ["recording.studio", "recording.instant", "recording.120fps"],
    "render": ["golden.frames", "golden.project"],
}
AREAS = ["export", "playback", "recording", "notes"]


def log(message):
    print(time.strftime("%H:%M:%S"), message, file=sys.stderr, flush=True)


def run(args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, text=True, **kwargs).stdout.strip()


def gh_json(*args):
    return json.loads(run(["gh", *args]) or "null")


def resolve(args):
    repo = args.repo
    if args.pr:
        pr = gh_json("api", "repos/{}/pulls/{}".format(GH_REPO, args.pr))
        head = pr["head"]["sha"]
        run(["git", "-C", repo, "fetch", "--quiet", "--filter=blob:none", "origin", head, "main"])
        # A fork's branch name means nothing here: never start Notes on it.
        branch = pr["head"]["ref"] if (pr["head"].get("repo") or {}).get("full_name") == GH_REPO else None
    else:
        run(["git", "-C", repo, "fetch", "--quiet", "--filter=blob:none", "origin", "main"])
        head = fetch_binaries.ensure_commit(repo, args.head)
        branch = None
    base = fetch_binaries.ensure_commit(repo, args.base) if args.base else run(["git", "-C", repo, "merge-base", head, "origin/main"])
    return head, base, branch


def select_rows(plan, areas):
    """auto (a plan): exactly the rows the impact map chose; mini and box rows
    stay in the plan for other machines. An explicit area: all its rows."""
    if plan:
        runnable = {r for area_rows in PROOF_ROWS.values() for r in area_rows}
        return sorted({e["id"] for e in plan["rows"]["kit"]} & runnable)
    return [r for a in areas if a in PROOF_ROWS for r in PROOF_ROWS[a]]


def areas_for(args, head, base):
    if args.area == "render":
        return ["export", "playback", "render"], None
    if args.area != "auto":
        return [args.area], None
    # The two builds the kit compares, diffed directly (a base that is not an
    # ancestor of the head still counts), NUL-separated so no path is quoted.
    files = run(["git", "-C", args.repo, "diff", "-z", "--name-only", "--no-renames", base, head]).split("\0")
    plan = impact.ImpactMap.load().plan([f for f in files if f])
    return plan["areas"], plan


def fetch(rev, args):
    cmd = [sys.executable, str(HERE / "fetch_binaries.py"), rev, "--target", args.target, "--repo", args.repo,
           "--dest", args.bin_dir, "--wait" if args.no_build_request else "--build-if-missing"]
    return run(cmd).splitlines()[-1]


BASELINE_WORKFLOWS = (".github/workflows/proof-baseline.yml", ".github/workflows/proof-kit.yml")


def find_artifact(name):
    # Main's baselines come only from this repository's baseline and kit runs,
    # never from a pull request's run.
    return fetch_binaries.find_artifact(name, BASELINE_WORKFLOWS, allow_pr=False, branches=("main",))


def download(artifact, dest):
    if Path(dest).exists():
        shutil.rmtree(dest)
    subprocess.run(["gh", "run", "download", str(artifact["workflow_run"]["id"]), "-R", GH_REPO,
                    "-n", artifact["name"], "-D", str(dest)], check=True)
    return Path(dest) / "baseline.json"


def merge_into(target, source, definitions):
    # Rows measured with other row code or fixtures are not main's numbers now.
    data = json.loads(Path(source).read_text())
    if data.get("definitions") != definitions:
        return target
    if target is None:
        return data
    for row_id, row in data.get("rows", {}).items():
        target["rows"].setdefault(row_id, row)
    return target


def keep_measured(local, fresh, definitions):
    """Add rows just measured to this machine's cached baseline (dropping a
    cached one measured with other rows or fixtures) and return its path."""
    cached = json.loads(Path(local).read_text()) if Path(local).exists() else None
    if cached is not None and cached.get("definitions") != definitions:
        cached = None
    merged = merge_into(cached, fresh, definitions)
    if merged is None:
        raise SystemExit("the baseline just measured has other definitions than these tools")
    Path(local).parent.mkdir(parents=True, exist_ok=True)
    Path(local).write_text(json.dumps(merged, indent=1, sort_keys=True) + "\n")
    return Path(local)


def baseline_for(key, machine, rows, work, cache, definitions):
    """Main's stored rows for these inputs on this machine, merged from this
    machine's cache, the Proof baseline workflow's artifact and the per-row
    artifacts fan-out runs leave. Returns (merged file or None, rows missing)."""
    local = Path(cache) / "{}-{}.json".format(key, machine)
    merged = json.loads(local.read_text()) if local.exists() else None
    if merged is not None and merged.get("definitions") != definitions:
        merged = None
    names = ["proof-baseline-{}-{}".format(key, machine)] + ["proof-baseline-{}-{}-{}".format(key, machine, r) for r in rows]
    for name in names:
        if merged is not None and all(r in merged["rows"] for r in rows):
            break
        artifact = find_artifact(name)
        if artifact:
            log("baseline rows from {} (run {})".format(name, artifact["workflow_run"]["id"]))
            merged = merge_into(merged, download(artifact, Path(work) / ("dl-" + name)), definitions)
    if merged is None:
        return None, list(rows)
    Path(cache).mkdir(parents=True, exist_ok=True)
    local.write_text(json.dumps(merged, indent=1, sort_keys=True) + "\n")
    return local, [r for r in rows if r not in merged["rows"]]


def proof_cmd(*args):
    return [sys.executable, str(HERE / "proof.py"), *args]


def prove_machine_rows(args, rows, base_bins, head_bins, base_key, base_sha, out):
    def common(row_list):
        return ["--fixtures", args.fixtures, "--machine", args.machine, "--rows", ",".join(row_list),
                "--reps", str(args.reps), "--have", args.have, "--work", str(Path(args.work) / "proof")]
    definitions = fixtures.definitions(args.fixtures)
    baseline, missing = baseline_for(base_key, args.machine, rows, args.work, args.cache, definitions)
    if missing:
        log("no stored main rows {} for inputs {} on {}: measuring them now (kept for the next proof)".format(
            missing, base_key, args.machine))
        fresh = Path(args.work) / "measured-baseline.json"
        # A baseline that could not be measured whole (rows this machine cannot
        # run, or main erroring) is not kept: compare then measures main beside
        # the head and reports those rows in its table.
        measured = subprocess.run(proof_cmd("baseline", "--bins", base_bins, "--out", str(fresh), "--key", base_key,
                                            "--sha", base_sha, *common(missing))).returncode == 0
        if measured:
            shared = Path(out).parent / "measured-baseline"
            shared.mkdir(parents=True, exist_ok=True)
            shutil.copy2(fresh, shared / "baseline.json")
            (shared / "name.txt").write_text("proof-baseline-{}-{}-{}\n".format(base_key, args.machine, "+".join(missing)))
            baseline = keep_measured(Path(args.cache) / "{}-{}.json".format(base_key, args.machine), fresh, definitions)
    # A report left by an earlier run must never stand for this one.
    report = Path(out) / "report.md"
    if report.exists():
        report.unlink()
    code = subprocess.run(proof_cmd("compare", "--base-bins", base_bins, "--head-bins", head_bins,
                                    *(["--baseline", str(baseline)] if baseline else []), "--control", str(args.control),
                                    "--expect-change", args.expect_change, "--out", str(out),
                                    *(["--golden", "--timing-rows", args.timing_rows] if not args.no_golden else []),
                                    *(["--sequential"] if not args.fixed_reps else []),
                                    *common(rows))).returncode
    if not report.exists():
        return 2, "INCOMPLETE: the comparison wrote no report (exit {})".format(code)
    return code, report.read_text()


def own_runs(runs):
    """Only this repository's own runs: a fork's run uses the fork's copy of
    the workflow, so its results are not evidence."""
    return [r for r in (runs or {}).get("workflow_runs", [])
            if (r.get("head_repository") or {}).get("id") == (r.get("repository") or {}).get("id")]


def prove_notes(args, head, branch, base_key, out):
    runs = gh_json("api", "repos/{}/actions/workflows/meetings-reliability.yml/runs?head_sha={}&per_page=5".format(GH_REPO, head))
    dispatched = False
    if not own_runs(runs) and branch and args.dispatch_notes:
        log("no scripted-meeting run for {}; dispatching one on {}".format(head[:10], branch))
        subprocess.run(["gh", "workflow", "run", "meetings-reliability.yml", "-R", GH_REPO, "--ref", branch], check=True)
        dispatched = True
    deadline = time.time() + args.wait_min * 60
    done = []
    while time.time() < deadline:
        runs = gh_json("api", "repos/{}/actions/workflows/meetings-reliability.yml/runs?head_sha={}&per_page=5".format(GH_REPO, head))
        listed = own_runs(runs)
        done = [r for r in listed if r["status"] == "completed"]
        if done or (not listed and not dispatched):
            break
        log("waiting for the scripted-meeting run on {}".format(head[:10]))
        time.sleep(60)
    if not done:
        return 2, "| notes | | | | | | INCOMPLETE: no completed meetings-reliability run for {} |".format(head[:10])
    run_id = done[0]["id"]
    artifact = find_artifact("proof-baseline-{}-meetings-reliability".format(base_key))
    if artifact is None:
        # The newest trusted Notes baseline of any key, from recent baseline
        # runs: the Notes rows read the scripted meetings, not the build, so an
        # older main's rows still apply.
        try:
            runs = gh_json("api", "repos/{}/actions/workflows/proof-baseline.yml/runs?status=success&per_page=30".format(GH_REPO))
        except subprocess.CalledProcessError:
            runs = None
        for run in (runs or {}).get("workflow_runs", []):
            if run.get("event") == "pull_request":
                continue
            data = gh_json("api", "repos/{}/actions/runs/{}/artifacts?per_page=100".format(GH_REPO, run["id"]))
            found = [a for a in (data or {}).get("artifacts", []) if a["name"].endswith("-meetings-reliability")
                     and not a["expired"] and fetch_binaries.trusted(a, BASELINE_WORKFLOWS, allow_pr=False,
                                                                     branches=("main",))]
            if found:
                artifact = found[0]
                break
    if artifact is None:
        return 2, "| notes | | | | | | INCOMPLETE: no stored Notes baseline |"
    baseline = download(artifact, Path(args.work) / "notes-baseline")
    tables, failed, incomplete = [], False, False
    for platform in ("linux", "windows"):
        dest = Path(args.work) / "notes-run" / platform
        if dest.exists():
            shutil.rmtree(dest)
        got = subprocess.run(["gh", "run", "download", str(run_id), "-R", GH_REPO, "-n", "meetings-reliability-" + platform,
                              "-D", str(dest)]).returncode == 0
        if not got:
            incomplete = True
            tables.append("Notes {}: INCOMPLETE, run {} has no results for it".format(platform, run_id))
            continue
        result = subprocess.run([sys.executable, str(HERE / "notes_rows.py"), "compare", "--baseline", str(baseline),
                                 "--run", str(dest), "--platform", platform], stdout=subprocess.PIPE, text=True)
        failed |= result.returncode != 0
        tables.append(result.stdout.strip())
    (Path(out) / "notes.md").write_text("\n\n".join(tables) + "\n")
    return (1 if failed else 2 if incomplete else 0), "\n\n".join(tables)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("area", choices=["auto", "render"] + AREAS)
    parser.add_argument("--pr", type=int)
    parser.add_argument("--head")
    parser.add_argument("--base")
    parser.add_argument("--repo", default=str(HERE.parents[1]))
    parser.add_argument("--machine", default=os.environ.get("CAP_PROOF_MACHINE", ""),
                        help="machine class: blacksmith-macos-15 on CI, mini-m4 on the worker minis")
    parser.add_argument("--have", default=os.environ.get("CAP_PROOF_HAVE", "display,screen-capture"))
    parser.add_argument("--target", default="macos")
    parser.add_argument("--fixtures", default=os.environ.get("CAP_PROOF_FIXTURES", str(Path.home() / "cap-proof" / "fixtures")))
    parser.add_argument("--work", default=str(Path.home() / "cap-proof" / "work"))
    parser.add_argument("--cache", default=str(Path.home() / "cap-proof" / "baselines"))
    parser.add_argument("--bin-dir", default=os.environ.get("CAP_BIN_DIR", str(Path.home() / "cap-bin")))
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--control", type=int, default=2)
    parser.add_argument("--expect-change", default="", help="ROW.METRIC,... the change is meant to alter (frames of a deliberate look change)")
    parser.add_argument("--dispatch-notes", action="store_true", help="start the scripted meetings on the branch when the head has none")
    parser.add_argument("--wait-min", type=int, default=60)
    parser.add_argument("--grant-capture", action="store_true", help="CI runners only: grant screen capture to the fetched binaries")
    parser.add_argument("--out", default=str(Path.home() / "cap-proof" / "report"))
    parser.add_argument("--plan-json", help="write the plan (head, base, rows, notes) here and stop; fan-out runners use it")
    parser.add_argument("--only-rows", default="", help="run just these proof rows (one runner's share of a fan-out)")
    parser.add_argument("--no-notes", action="store_true")
    parser.add_argument("--timing-rows", default=None, help="rows that need timing statistics (default: from the impact map)")
    parser.add_argument("--no-golden", action="store_true", help="statistics on every row, as before golden outputs")
    parser.add_argument("--fixed-reps", action="store_true", help="always --reps head reps (no early stop)")
    parser.add_argument("--branch", default="", help="branch of the head, for dispatching the scripted meetings")
    parser.add_argument("--no-build-request", action="store_true",
                        help="never push a build request; wait for a build already running (CI tokens cannot push)")
    args = parser.parse_args(argv)
    if not args.pr and not args.head:
        parser.error("give --pr or --head")
    if not args.machine and not args.plan_json:
        parser.error("give --machine (or set CAP_PROOF_MACHINE): blacksmith-macos-15 on CI, mini-m4 on a worker mini")

    # Baselines are per machine class and main display mode: a 60 Hz and a
    # 120 Hz box are different machines for timing rows.
    if args.machine and not args.machine.endswith("hz") and args.machine != "meetings-reliability":
        args.machine = "{}-{}".format(args.machine, measure.display_tag())
    started = time.time()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    head, base, branch = resolve(args)
    branch = branch or args.branch or None
    areas, plan = areas_for(args, head, base)
    base_key = fetch_binaries.key_for(args.repo, base)[0]
    head_key = fetch_binaries.key_for(args.repo, head)[0]
    log("head {} (inputs {}), base {} (inputs {}), areas {}".format(head[:10], head_key, base[:10], base_key, areas))

    rows = select_rows(plan, areas)
    timing_areas = plan["timing_areas"] if plan else [a for a in areas if a != "render"]
    timing_rows = [r for a in timing_areas if a in PROOF_ROWS for r in PROOF_ROWS[a]]
    if args.timing_rows is not None:
        timing_rows = [r for r in args.timing_rows.split(",") if r]
    args.timing_rows = ",".join(timing_rows)
    if args.plan_json:
        Path(args.plan_json).write_text(json.dumps({
            "head": head, "base": base, "branch": branch, "head_key": head_key, "base_key": base_key,
            "areas": areas, "rows": rows if head_key != base_key else [], "notes": "notes" in areas,
            "timing_rows": timing_rows,
            "impact": impact.render(plan) if plan else "",
        }, indent=1) + "\n")
        print(Path(args.plan_json).read_text())
        return 0
    if args.only_rows:
        rows, areas, plan = [r for r in args.only_rows.split(",") if r], [], None
    if args.no_notes:
        areas = [a for a in areas if a != "notes"]

    sections, codes = [], []
    if rows and head_key == base_key:
        sections.append("Engine rows: head and base build from identical inputs (key {}), so the binaries are the same; nothing to measure.".format(head_key))
    elif rows:
        base_bins, head_bins = fetch(base, args), fetch(head, args)
        if args.grant_capture:
            # The second copies of main that proof.py baseline and compare
            # make; grants are by path, so they are granted before they exist.
            copies = [Path(args.work) / "proof" / "bins-aa", Path(args.work) / "proof" / "compare-aa" / "bins-aa"]
            for copy in copies:
                (copy / "bin").mkdir(parents=True, exist_ok=True)
            subprocess.run(["bash", str(HERE / "grant-capture.sh")] + [str(Path(b) / "bin" / n) for b in [base_bins, head_bins] + copies
                                                                      for n in ("cap", "cap-gpui")], check=True)
        code, table = prove_machine_rows(args, rows, base_bins, head_bins, base_key, base, out / "rows")
        codes.append(code)
        sections.append(table)
    if "notes" in areas:
        code, table = prove_notes(args, head, branch, base_key, out)
        codes.append(code)
        sections.append(table)
    if plan:
        sections.append(impact.render(plan))

    verdict = "FAIL" if 1 in codes else "INCOMPLETE" if any(codes) else ("PASS" if codes else "NOTHING MEASURED")
    minutes = (time.time() - started) / 60
    header = "# {} {} head {} vs main {} ({:.1f} min, {})".format(
        verdict, "#{}".format(args.pr) if args.pr else "", head[:10], base[:10], minutes, args.machine)
    report = header + "\n\n" + "\n\n".join(sections) + "\n"
    (out / "report.md").write_text(report)
    (out / "report.json").write_text(json.dumps({"verdict": verdict, "head": head, "base": base, "areas": areas,
                                                 "minutes": round(minutes, 1), "machine": args.machine}, indent=1) + "\n")
    print(report)
    return {"FAIL": 1, "INCOMPLETE": 2}.get(verdict, 0)


if __name__ == "__main__":
    sys.exit(main())
