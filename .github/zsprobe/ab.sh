#!/usr/bin/env bash
# Temporary zoom speed export A/B: base (#4387 head) vs head (zoom speed) CLI on one runner.
# Usage: ab.sh   (BINS=<dir with cap-base/ and cap-head/>, PROJECTS=<dir from make_projects.py>)
set -uo pipefail
OUT=${OUT:-$RUNNER_TEMP/ab}
BINS=${BINS:-$RUNNER_TEMP/bins}
PROJECTS=${PROJECTS:-$RUNNER_TEMP/projects}
REPS=${REPS:-2}
DEFAULT_PROJECTS=${DEFAULT_PROJECTS:-ref many v1 instant_legacy}
SPEED_PROJECTS=${SPEED_PROJECTS:-many_speeds v1_speeds}
RUN_V063=${RUN_V063:-1}
RES_ARGS=(); [[ -n ${RES:-} ]] && RES_ARGS=(--resolution "$RES")
WIN=0; [[ ${RUNNER_OS:-} == Windows ]] && WIN=1
EXE=""; (( WIN )) && EXE=.exe
mkdir -p "$OUT"
[[ ${RUNNER_OS:-} == Linux ]] && export LD_LIBRARY_PATH="$GITHUB_WORKSPACE/target/native-deps/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
py() { if (( WIN )); then python "$@"; else python3 "$@"; fi; }
now() { py -c 'import time; print(f"{time.time():.3f}")'; }
framemd5_file() { ffmpeg -v error -i "$1" -map 0:v -f framemd5 - | tr -d '\r' > "$2"; }
frames_md5() { grep -v '^#' "$1" | md5sum | cut -c1-32; }
audio_md5() { ffmpeg -v error -i "$1" -map 0:a -f md5 - 2>/dev/null | cut -d= -f2 | tr -d '\r'; }
nframes() { ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$1" | tr -d '\r'; }
cap_bin() { echo "$BINS/cap-$1/cap$EXE"; }

# export <side> <project> <tag>
export_one() {
  local side=$1 project=$2 tag=$3 bin
  bin=$(cap_bin "$side")
  [[ $side == v063 ]] && bin=$V063
  local work=$OUT/work-$tag.cap out=$OUT/$tag.mov
  rm -rf "$work"; cp -R "$PROJECTS/$project.cap" "$work"
  local t0 t1 rc
  t0=$(now)
  "$bin" --log-level info export "$work" -o "$out" --format mov "${RES_ARGS[@]}" > "$OUT/$tag.log" 2>&1
  rc=$?
  t1=$(now)
  framemd5_file "$out" "$OUT/$tag.framemd5"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$project" "$side" "$tag" "$(py -c "print(round($t1-$t0,3))")" "$rc" \
    "$(frames_md5 "$OUT/$tag.framemd5")" "$(audio_md5 "$out")" "$(nframes "$out")" | tee -a "$OUT/ab.tsv"
  [[ $rc != 0 ]] && tail -15 "$OUT/$tag.log"
  rm -rf "$work" "$out"
}

shipped_063() {
  V063=""
  cd "$OUT"
  if (( WIN )); then
    if curl -fsSL -o cap063-setup.exe 'https://cdn.crabnebula.app/asset/01M76BCTEPV9EXZ6HTEV815B0P'; then
      powershell -NoProfile -Command "Start-Process -Wait -FilePath '$(cygpath -w "$OUT/cap063-setup.exe")' -ArgumentList '/S','/D=C:\\cap063'"
      V063=$(find /c/cap063 -maxdepth 2 -iname 'cap-cli.exe' | head -1)
    fi
  elif [[ ${RUNNER_OS:-} == Linux ]]; then
    if curl -fsSL -o cap063.AppImage 'https://cdn.crabnebula.app/asset/01M768B4NZD7DHVSKG8TFY8QJB'; then
      chmod +x cap063.AppImage
      ./cap063.AppImage --appimage-extract >/dev/null 2>&1
      libs="$OUT/squashfs-root/usr/lib:$OUT/squashfs-root/usr/lib/cap:$OUT/squashfs-root/usr/lib/x86_64-linux-gnu"
      for cand in $(find squashfs-root -type f -perm -u+x \( -iname 'cap-cli' -o -iname 'cap' \)); do
        if LD_LIBRARY_PATH="$libs:$LD_LIBRARY_PATH" "$cand" --version > "$OUT/v063.txt" 2>&1; then
          V063="$OUT/$cand"; export LD_LIBRARY_PATH="$libs:$LD_LIBRARY_PATH"; break
        fi
      done
    fi
  fi
  cd - >/dev/null
  if [[ -n $V063 ]] && "$V063" --version > "$OUT/v063.txt" 2>&1; then
    echo "SHIPPED 0.6.3: $V063 $(tr -d '\r' < "$OUT/v063.txt")" | tee "$OUT/v063-found.txt"
  else
    echo "SHIPPED 0.6.3: not available on this runner" | tee "$OUT/v063-found.txt"
    V063=""
  fi
}

: > "$OUT/ab.tsv"
for side in base head; do echo "$side $(tr -d '\r' < "$BINS/cap-$side/head.sha")" | tee -a "$OUT/bins.txt"; done

# 1. Default output: base vs head, interleaved.
for project in $DEFAULT_PROJECTS; do
  for r in $(seq 1 "$REPS"); do
    order="base head"; (( r % 2 == 0 )) && order="head base"
    for side in $order; do export_one "$side" "$project" "$project-$side-$r"; done
  done
done

# 2. Speeds are honoured: head renders the speed projects differently from the defaults.
for project in $SPEED_PROJECTS; do
  export_one head "$project" "$project-head-1"
  # The matching default project, so the speed check has its reference here.
  default=${project%_speeds}
  [[ " $DEFAULT_PROJECTS " == *" $default "* ]] || export_one head "$default" "$default-head-1"
done

# 3. Shipped 0.6.3 opens a project saved with speeds and renders it as it renders the defaults.
[[ $RUN_V063 == 1 ]] && shipped_063
if [[ -n ${V063:-} ]]; then
  for project in many many_speeds; do export_one v063 "$project" "$project-v063-1"; done
fi

py - "$OUT/ab.tsv" "$OUT" "$PROJECTS" <<'PY' | tee "$OUT/summary.txt"
import json, os, sys
out_dir, projects_dir = sys.argv[2], sys.argv[3]
STEP = 0.008


def frames(tag):
    tb, result = None, []
    for line in open(os.path.join(out_dir, f"{tag}.framemd5")):
        if line.startswith("#tb 0:"):
            num, den = line.split(":")[1].strip().split("/")
            tb = int(num) / int(den)
        elif line.strip() and not line.startswith("#"):
            parts = [p.strip() for p in line.split(",")]
            result.append((int(parts[2]) * tb, parts[5]))
    return result


def instant_bounds(project):
    config = json.load(open(os.path.join(projects_dir, f"{project}.cap", "project-config.json")))
    zooms = config.get("timeline", {}).get("zoomSegments", [])
    return [b for z in zooms if z.get("instantAnimation") for b in (z["start"], z["end"])]


def in_cut_window(t, bounds):
    # Between the last step before an instant bound and the first step after it.
    lo = int(t / STEP) * STEP
    return any(lo - 1e-9 < b <= lo + STEP + 1e-9 for b in bounds)


rows = [l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if l.strip()]
def md5s(project, side):
    return sorted(set(r[5] for r in rows if r[0] == project and r[1] == side))
ok = True
for r in rows:
    if r[4] != "0":
        ok = False
        print(f"FAIL export rc={r[4]} {r[2]}")
for project in [p for p in ("ref", "many", "v1", "instant_legacy") if any(r[0] == p and r[1] == "base" for r in rows)]:
    base, head = md5s(project, "base"), md5s(project, "head")
    audio = sorted(set(r[6] for r in rows if r[0] == project))
    deterministic = len(base) == 1 and len(head) == 1
    same = deterministic and base == head
    bounds = instant_bounds(project)
    ok &= deterministic and len(audio) == 1
    print(f"DEFAULT {project}: base={base} head={head} identical={same} audio_identical={len(audio) == 1} instant_bounds={bounds}")
    if not bounds:
        ok &= same
        continue
    tags = [r[2] for r in rows if r[0] == project]
    base_frames = frames(next(t for t in tags if "-base-" in t))
    head_frames = frames(next(t for t in tags if "-head-" in t))
    if len(base_frames) != len(head_frames):
        ok = False
        print(f"  FAIL frame count {len(base_frames)} vs {len(head_frames)}")
        continue
    changed = [(i, t) for i, ((t, a), (_, b)) in enumerate(zip(base_frames, head_frames)) if a != b]
    stray = [(i, round(t, 4)) for i, t in changed if not in_cut_window(t, bounds)]
    window = [(i, round(t, 4)) for i, t in enumerate(f[0] for f in base_frames) if in_cut_window(t, bounds)]
    print(f"  frames={len(base_frames)} changed={[(i, round(t, 4)) for i, t in changed]}")
    print(f"  frames inside a cut window={window} changed_outside_cut_windows={stray}")
    ok &= not stray
    if project == "instant_legacy":
        ok &= bool(changed)
for project, default in (("many_speeds", "many"), ("v1_speeds", "v1")):
    sped, plain = md5s(project, "head"), md5s(default, "head")
    if not sped:
        continue
    differs = bool(sped) and sped != plain
    ok &= differs
    print(f"SPEEDS {project}: {sped} vs {default} {plain} honoured={differs}")
plain, sped = md5s("many", "v063"), md5s("many_speeds", "v063")
if plain or sped:
    same = len(plain) == 1 and plain == sped
    ok &= same
    print(f"V063 many={plain} many_speeds={sped} field_ignored={same}")
print("VERDICT", "PASS" if ok else "FAIL")
PY
grep -q "VERDICT PASS" "$OUT/summary.txt"
