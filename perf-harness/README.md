# Screenshot perf harness (phase 3 prep)

Measurement only. Nothing here changes Cap's code. Scratch CI branch: `shots064-probe/perf-harness`
(the harness lives under `perf-harness/` there, workflow `.github/workflows/shots064-perf.yml`).
Publish edits with `zsh ci/push.sh` (temp index, new commit, never a force push). Delete the branch
when phase 3 is done: `git push origin --delete shots064-probe/perf-harness`.

## Layout

| path | what |
|---|---|
| `ci.env` | what the CI run does: `COMBINED_RUN_ID` (a #4817 "Screenshots test app" run), `BASE_REF`, `JOBS` (quality mac e2e), `ROUNDS`, `PER`, `RELIAB_N` |
| `ci/shots064-perf.yml` | the workflow (jobs: quality, base-app, mac-speed, mac-reliab x3, e2e Windows + Linux) |
| `mac/setup.sh` | unzip both test apps, compile tools, TCC grants (SIP-off Macs: hosted runners, rmac5-8) |
| `mac/speed.sh` | interleaved base vs combined timings, ABBA rounds, one fresh launch per block |
| `mac/reliab.sh` | 1,000+ captures per mode, random rects, every output decoded against the fixture |
| `mac/idle.sh` | CPU and memory at rest: fresh, with N cards, with P pins |
| `mac/analyze.py` | `speed|reliab|idle <work dir>` -> markdown + `trials.csv` |
| `mac/tools/pw.swift` | `pw clip` (pasteboard change times), `pw winwatch` (window appear times), `pw fixture` (coordinate-coded full-screen fixture + a text band), `pw wins`, `pw displays`, `pw wall` |
| `mac/tools/inp.swift`, `rec120.swift` | synthetic input with an event log, 120 fps region recorder (from the audit rigs) |
| `mac/check_out.py` | one capture vs the fixture: ok / black / flat / empty / wrong region / wrong size |
| `quality/` | corpus + `shotenc` (Rust: Cap's own encoders and the candidates) + `metrics.py` (SSIMULACRA2, Butteraugli, SSIM) |
| `e2e/linux.sh`, `e2e/windows.ps1`, `e2e/steps.py` | end-to-end screenshot run per platform, PASS/FAIL table |

## How the numbers are taken

- **Clock:** inp and rec120 log the mach host clock; `pw` logs mach + Unix time; the app's tracing
  log is Unix time. `analyze.py` puts everything on Unix time through `CAL` pairs in `ev.log`.
- **Events:** shortcut = inp key event; release = inp mouse up (or the confirm click on base, or
  the `A` key in All-In-One, or `self-timer fired` for Timer); picker visible = first display-sized
  window of the app on screen (`pw winwatch`, 4 ms poll); capture start = `taking a screenshot`;
  bundle file on disk = `screenshot captured` (logged after the PNG is written); export file =
  `screenshot saved`; clipboard = first pasteboard change (`pw clip`, 2 ms poll); card = first
  small window on screen after the capture, and the `screenshot cards shown` log; editor = first
  editor-sized window after the capture.
- **Not logged by the app:** the moment pixels are grabbed (inside `capture_and_write`), the
  editor's first paint. Window-on-screen time is the proxy; for paint-exact numbers run speed with
  rec120 on a box (`REC=1`, see entry.sh in the capture audit for the ROI method).
- **Fairness:** both variants get the same store (test shortcuts cmd+alt+1..9/0/P, onboarding done,
  sounds off, light theme), the same fixture under the capture, the same rects. Scenario
  `copysave`: base = postScreenshotBehaviour copy; combined = card + copy + save to export folder.
  Base pickers need a confirm click: the harness finds Cap's blue button and clicks it, and the
  release-based numbers start from that click.

## Harness rules that matter (12-04)

- `inp` stays alive 50 ms after every mouse down/up and key/keydown/keyup; exiting straight after
  posting dropped about one event in 3,000.
- Loops never sleep for the picker: `p0=$(picker_count); hotkey N; wait_picker "$p0"` (lib.sh) waits
  until `pw winwatch` reports a new display-sized window. PTS_W/PTS_H must be exported.
- All-In-One runs start with `gpui_all_in_one.rememberLastSelection=false`, and its latency is timed
  from the A key, not mouse-up.
- Correctness rows (cards in Fullscreen, All-In-One rect, Area no-file) need 1,000-capture runs.

## Run on a Mac box (rmini2-4, rmac5-8; auditors and builders first)

```zsh
H=$(MINIPICK_HOSTS="rmini2 rmini3 rmini4 rmac5 rmac6 rmac7 rmac8" minipick take perf-shots)
rsync -a --exclude out ~/capfix/screenshot-perf/ $H:work/screenshot-perf/
# both zips on the box (base from the perf run's perf-base-app artifact, combined from #4817's test app)
ssh $H 'cd work/screenshot-perf && bash mac/setup.sh ~/work/z/base ~/work/z/all ~/work/apps'
# EC2 Macs: G=/Users/Shared/shots064/tools/g.sh   minis: G="sudo launchctl asuser 501 sudo -u $USER"
ssh $H '. ~/work/apps/env.sh; export G=... WORK=~/work/perf/speed; bash work/screenshot-perf/mac/speed.sh 5 4'
ssh $H '. ~/work/apps/env.sh; export G=... WORK=~/work/perf/rel; bash work/screenshot-perf/mac/reliab.sh all 1000 area full prev window aio text'
ssh $H '. ~/work/apps/env.sh; export G=... WORK=~/work/perf/idle; bash work/screenshot-perf/mac/idle.sh 5 3 60'
minipick done perf-shots
```
On a mini the TCC grants must exist already (SIP on): the audit rigs' grants for bash/zsh/python
cover the tools once they are compiled at the same path; add the two app binaries by hand.

## Run the quality bench anywhere with cargo (not the laptop)

```
bash quality/run.sh <Cap checkout> <out dir>        # JXL_TOOLS=<dir with ssimulacra2, butteraugli_main> optional
```

## Windows / Linux end to end

CI job `e2e` builds the combined app (debug: the card and history hooks are debug-only) and runs
`e2e/windows.ps1` (windows-2022, 1920x1080) or `e2e/linux.sh` (Xvfb 1920x1080 + openbox, X11).
Every step is a fresh launch on one shared profile; results in `e2e.tsv` plus a screen grab per step.
