#!/usr/bin/env python3
"""List the proof rows a change must run, from scripts/proof/impact-map.json.

    impact.py --pr N                 a pull request's files (gh)
    impact.py --base REF --head REF  files that differ between two commits (git)
    impact.py --files FILE           one path per line ('-' for stdin)
    [--json]                         machine-readable output for kit.py

Output groups the rows by how they run: kit rows (scripts/proof/kit.py, with
the area and machine), CI rows (run by themselves; listed so a reviewer knows
which results to read), and box rows (a machine the kits cannot drive yet).
Each row lists the files that pulled it in. A desktop file that no rule names
gets the fallback rows, so an unmapped change is never unmeasured.
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAP_FILE = HERE / "impact-map.json"
GH_REPO = "CapSoftware/Cap"


def glob_regex(pattern):
    out, i = [], 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out.append("(?:.*/)?")
            i += 3
        elif pattern.startswith("**", i):
            out.append(".*")
            i += 2
        elif pattern[i] == "*":
            out.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(pattern[i]))
            i += 1
    return re.compile("^" + "".join(out) + "$")


class ImpactMap:
    def __init__(self, data):
        self.rows = data["rows"]
        self.rules = [(rule, [glob_regex(p) for p in rule["paths"]]) for rule in data["rules"]]
        self.fallback = data["fallback"]
        self.fallback_res = [glob_regex(p) for p in self.fallback["paths"]]

    @classmethod
    def load(cls, path=MAP_FILE):
        return cls(json.loads(Path(path).read_text()))

    def rows_for(self, files):
        needed, unmapped, timing = {}, [], set()
        for path in files:
            matched = False
            for rule, regexes in self.rules:
                if any(r.match(path) for r in regexes):
                    matched = True
                    for row in rule["rows"]:
                        needed.setdefault(row, set()).add(path)
                        if rule.get("timing"):
                            timing.add(row)
            if not matched:
                if any(r.match(path) for r in self.fallback_res):
                    unmapped.append(path)
                    for row in self.fallback["rows"]:
                        needed.setdefault(row, set()).add(path)
                        if self.fallback.get("timing"):
                            timing.add(row)
        return {row: sorted(paths) for row, paths in needed.items()}, unmapped, timing

    def plan(self, files):
        needed, unmapped, timing = self.rows_for(files)
        groups = {"kit": [], "ci": [], "box": []}
        for row_id in sorted(needed):
            spec = self.rows.get(row_id)
            if spec is None:
                raise SystemExit("impact-map.json rule names unknown row " + row_id)
            entry = dict(spec, id=row_id, files=needed[row_id])
            groups[spec["how"]].append(entry)
        areas = sorted({e["area"] for e in groups["kit"]})
        timing_areas = sorted({e["area"] for e in groups["kit"] if e["id"] in timing})
        return {"files": len(files), "areas": areas, "timing_areas": timing_areas, "rows": groups, "unmapped": unmapped}


def changed_files(args):
    if args.pr:
        # Against the merge base with main, as the kit proves it: a stacked
        # pull request includes the changes below it.
        head = subprocess.run(["gh", "api", "repos/{}/pulls/{}".format(GH_REPO, args.pr), "--jq", ".head.sha"],
                              check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
        subprocess.run(["git", "-C", args.repo, "fetch", "--quiet", "--filter=blob:none", "origin", head, "main"], check=True)
        base = subprocess.run(["git", "-C", args.repo, "merge-base", head, "origin/main"],
                              check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
        out = subprocess.run(["git", "-C", args.repo, "diff", "-z", "--name-only", "--no-renames", base, head],
                             check=True, stdout=subprocess.PIPE, text=True).stdout.replace("\0", "\n")
    elif args.base and args.head:
        # NUL-separated: git quotes non-ASCII paths otherwise, and a quoted path
        # matches no rule. Two commits, compared directly, as the kit does.
        out = subprocess.run(["git", "-C", args.repo, "diff", "-z", "--name-only", "--no-renames", args.base, args.head],
                             check=True, stdout=subprocess.PIPE, text=True).stdout.replace("\0", "\n")
    elif args.files:
        out = sys.stdin.read() if args.files == "-" else Path(args.files).read_text()
    else:
        raise SystemExit("give --pr, --base and --head, or --files")
    return sorted({line.strip() for line in out.splitlines() if line.strip()})


def render(plan):
    lines = ["{} files; kit areas: {}; timing statistics for: {}".format(
        plan["files"], ", ".join(plan["areas"]) or "none", ", ".join(plan.get("timing_areas", [])) or "none (golden outputs only)"), ""]
    titles = {"kit": "Run with scripts/proof/kit.py", "ci": "CI runs these by itself (read their results)",
              "box": "Needs a machine the kits do not drive yet"}
    for how in ("kit", "ci", "box"):
        if not plan["rows"][how]:
            continue
        lines.append(titles[how] + ":")
        for row in plan["rows"][how]:
            where = row.get("machine") or row.get("where", "")
            sample = ", ".join(row["files"][:3]) + (" +{}".format(len(row["files"]) - 3) if len(row["files"]) > 3 else "")
            lines.append("  {:22} {:24} {}  <- {}".format(row["id"], where, row["summary"], sample))
        lines.append("")
    if plan["unmapped"]:
        lines.append("No rule names these desktop files, so they get the fallback rows: " + ", ".join(plan["unmapped"][:8]))
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pr", type=int)
    parser.add_argument("--base")
    parser.add_argument("--head")
    parser.add_argument("--files")
    parser.add_argument("--repo", default=".")
    parser.add_argument("--map", default=str(MAP_FILE))
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    plan = ImpactMap.load(args.map).plan(changed_files(args))
    print(json.dumps(plan, indent=1) if args.json else render(plan))
    return 0


if __name__ == "__main__":
    sys.exit(main())
