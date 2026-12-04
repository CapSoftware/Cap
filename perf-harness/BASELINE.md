# Screenshot baseline: shots064/base vs combined (#4817 at 030cedf545)

Runs: 47014446919 (quality, e2e), 47020632678 (macOS speed + idle, quality v2, e2e v2, reliability
in progress). Raw: `out/ci-<run>/`. macOS numbers come from a hosted `macos-15` VM (3 cores,
1024x768 at 1x, paravirtual Metal), both builds release, interleaved ABBA, 5 rounds x 4 captures,
scenario card + copy + save (base: copy). Treat absolute values as VM values; deltas are same-box.

## Speed (median ms, warm = captures 2-4 after launch)

| mode | metric | base | combined | note |
|---|---|---|---|---|
| Area | shortcut -> picker window | 71 | 300 (cold 119) | **REGRESSION** with a card on screen |
| Area | freeze grab (app log) | n/a | 26-40 no card / 184-269 with cards | grows with card count |
| Area | release -> bundle file | 200 | 187 | both include the fixed 150 ms settle |
| Area | release -> clipboard | 208 | 248 | **+40 ms**, copy re-decodes + re-encodes |
| Area | release -> card window | n/a | 231 | |
| Fullscreen | release -> bundle file | 60-65 | 231-239 (cold 83) | **REGRESSION** with a card on screen (hide + 150 ms) |
| Fullscreen | release -> clipboard | 74 | 321 (cold 182) | **REGRESSION** +247 warm, +96 cold |
| Window | click -> bundle file | not comparable | 323 | base's Window shortcut captures the front window at once |
| Prev Area | shortcut -> bundle file | n/a | 214 | |
| Timer | fire -> bundle file | n/a | 196 | |
| All-In-One | A key -> capture start | n/a | **390** | then 565 to file; slowest mode |
| Text | release -> clipboard text | n/a | 1176 (cold 1606) | OCR on the VM |
| Editor | capture -> editor window | 37 | 41 | same |
| all | shortcut -> app received | 26-34 | 26-35 | same |

Editor Done/save (cmd+S) produced no "screenshot saved" in either build: not measured yet.

## Idle (60 s, CPU from cumulative CPU time)

| state | base CPU % / RSS MB | combined CPU % / RSS MB |
|---|---|---|
| fresh, main closed | 0.02 / 100 | 0.05 / 102 |
| 5 captures (cards / stack) | 0.70 / 118 | 0.64 / 153 (**+35 MB**) |
| + 3 pins | n/a | 0.77 / 156 |

## Reliability (1,000 captures per mode, run 47020632678; random rects decoded against the fixture)

| variant | mode | ok | not ok | what |
|---|---|---|---|---|
| base | area | 882 | 63 nofixture + 55 size | harness: rects reaching the Dock (same rate on both builds) |
| base | full | 1000 | 0 | |
| base | window | 1000 | 0 | |
| combined | area | 877 | 68 nofixture + 54 size + 1 no file | same harness Dock overlap as base; 1 capture wrote no file |
| combined | full | 596 | **404** | **cards captured mid-fade** in the Fullscreen image (ghost cards at the left edge) |
| combined | prev | 97 | **903 black** | **every Previous Area capture from #98 on is pure black**, logs identical to good ones; cause not known yet (app or VM display state), repro on a box owed |
| combined | window | 999 | 1 no file | window-only grabs never went black |
| combined | aio | 97 | **804 black** + 69 region + 17 nofixture + 8 size + 5 no file | black from capture #192 (03:47Z, 56 min into the job) onwards |
| combined | text | 0 | 992 no text found | ran after aio went black; OCR saw a black screen |

**Black captures: app or VM?** In both combined jobs the captures turned black partway through
(prev from #98 at 84 min, aio from #192 at 56 min) and stayed black across fresh app launches
(text, a new process, never saw the fixture). That points at the runner's display, not Cap, but it
is NOT PROVEN: base never hit it (its live-grab modes ran in the first 70 min). Run 3
(47068665462) repeats 1,000/mode with an independent screen probe (screencapture of a fixture
patch + fixture window state every 25 captures) and the black-prone modes first.

Growth: no file-handle or window leak (fds 60 -> 65, windows flat on both). Threads: combined steps
to 34-55 in the first 25 captures then stays flat (pools), base 14-18. **Memory peaks: combined
Window loop 1,167 MB at capture 200, Area loop 799 MB at 400** (base peaks: Window 180, Area 180,
Fullscreen 155 MB); combined then falls under VM memory pressure, so freed vs compressed is unknown. Card windows are destroyed and recreated on
every capture (new window id each time), not leaked.

## Quality vs size (15-image corpus; full tables in out/ci-47020632678/perf-quality/quality.md)
- Cap PNG (kernel, level 6 strips): 12.5 MB total, pixel-exact, no colour chunk.
- Lossless: libwebp lossless m4 **-43%** (0.7 s per 4 MP), oxipng o1 -15% / o2 -18% (pixel-exact,
  0.2-3 s per image), Cap's current WebP (image-webp) -5%, zopfli no better than o2 at 30x time.
- Clipboard image is RGBA even when opaque: +5% bytes, +30% encode time.
- Lossy at Cap's JPEG q90 quality (SSIMULACRA2): mozjpeg 4:4:4 q93 reaches 12/12 images at -4.7%;
  libwebp sharp-YUV reaches 8/12 (UI and text, not photos) at -55% on the shared subset.
- Metadata: nothing to strip (IHDR/IDAT/IEND only).

## Windows / Linux end to end (debug build, hosted runners, run 2)
Windows: Fullscreen, Area, Previous Area, Window, Timer, All-In-One, card actions, Pin, History
(log only), editor open, JPEG/WebP/border output PASS. Text: started, found no text on the target
(harness placement, retest). Scrolling: opens "choose the area", not driven.
Linux X11: same list PASS except Timer/Text/Scrolling ("not in this build") and Pin (not available).
To confirm: Linux Area is 401x301 for a 400x300 drag both runs (Windows 400x300 / 396x300).

## Reliability rerun (run 47068665462, Area rects kept off the Dock, screen probe every 25 captures)

| variant | mode | ok | not ok | screen probe | RSS MB start / peak |
|---|---|---|---|---|---|
| base | area | 994 | 6 size (drag rounding, same on both) | clean | 98 / 195 |
| base | full | 1000 | 0 | clean | 99 / 132 |
| base | window | 1000 | 0 | clean | 99 / 180 |
| combined | area | 993 | 6 size + 1 no file (+1 clipboard miss) | clean | 89 / **1,259** |
| combined | full | 576 | **424 cards mid-fade in the image** (repro of run 2: 404) | clean | 100 / **1,562** |
| combined | prev | 1000 | 0 | clean | 120 / **1,679** (steady +150 MB per 100 captures) |
| combined | aio | 557 | **421 wrong region** + 19 nofixture + 3 size | clean | 101 / 993 |
| combined | text | 69 | 931 no text: **screen itself went white** from ~#23 (probe) | **38 of 41 probes white** | 101 / 280 |

Reproduced on a second runner: Fullscreen captures Cap's fading cards (~41%), and the combined app's
memory climbs past 1.2-1.7 GB during capture loops while base stays under 200 MB; in Previous Area it
grows steadily (+150 MB per 100 captures, 120 -> 1,493 MB), which reads as a leak. One Area capture
in 1,000 writes no file and misses the clipboard (both runs).

**All-In-One area captures the wrong rectangle** in 421 of 1,000 (run 2: 69): both origin and size
differ from the drawn selection, and consecutive captures repeat the same stale rect (e.g. #15 and
#16 both 221x13 at 557,641 for different drags). The A key was pressed 200 ms after mouse-up, as a
quick user would. Likely the HUD captures a selection that is not the one just drawn.

**Black captures (run 2) are the runner's display, not Cap:** with the probe on, Previous Area was
1,000/1,000 correct, and during Text mode the independent probe (`screencapture`, no Cap involved)
saw the whole display white, menu bar and Dock included, while Cap's own windows were only the
transient picker and the main window. Text results in this job are therefore void; Text needs a box.

## Re-measure on 0e824be59b vs base 9916629ba6 (runs 47131034270 e2e, 47137046976 macOS)

| # | Item | 030cedf545 | 0e824be59b | base | verdict |
|---|---|---|---|---|---|
| 1a | Area picker with a card up | 300 ms | 112 ms (freeze grab 26 ms) | 75 ms | FIXED (card wait); +32 ms picker delta remains with or without cards |
| 1b | Fullscreen with a card up, release -> file | 231 ms | 219 ms | 52 ms | STILL REGRESSED |
| 1c | Fullscreen with a card up, release -> clipboard | 321 ms | 365 ms | 64 ms | STILL REGRESSED |
| 2 | Fullscreen captures cards mid-fade | 424/1000 | 426/1000 | 0/1000 | STILL REGRESSED |
| 3 | Memory peak (Area / Full / Prev / AIO) | 1259 / 1562 / 1679 / 993 MB | 698 / 1385 / 1471 / 763 MB | 185 / 132 MB | STILL REGRESSED |
| 3b | Previous Area growth | +150 MB/100 | +270 MB/100 over the first 500 (123 -> 1470 MB), then flat | n/a | STILL REGRESSED |
| 4 | All-In-One wrong/stale rect | 421/1000 | 387/1000 (165 share an identical stale rect) + 3 no file | n/a | STILL REGRESSED |
| 5 | Area release -> clipboard | +40 ms | +28 ms (238 vs 210) | 210 ms | STILL REGRESSED |
| 6 | Area drag that captures nothing | 1/1000 | 1/1000 (picker froze, no "taking a screenshot") | 0/1000 | STILL REGRESSED |
| 7 | Linux Area/Prev off-by-one | 401x301 | 401x301 | Windows 400x300 / 396x300 | STILL REGRESSED |
| new | Editor on screen after capture | 41 ms | 341 ms (window opened +11 ms in the log, on screen +350) | 40 ms | NEW |
| new | Idle CPU with 3 pins | 0.77% | 1.61% | n/a | NEW |

## Status 12-04 (see ~/capfix/cleanshot-parity/PERF-REGRESSIONS.md for IDs and owners)
- Closed as harness artifacts: PERF-06 (All-In-One stale rect), PERF-07 (All-In-One A key timing),
  PERF-09 (Area drag with no file). The 0e824be59b rows for items 4 and 6 above are void.
- Fixed: PERF-10 (editor first frame), PERF-11 (idle CPU with pins).
- In flight: PERF-01..05, 08, 12, 13; probe run 47296154359 measures the C + A + J2 fixes together.
- Harness changes behind the closures: `inp` lingers 50 ms after mouse down/up and key/keydown/keyup;
  All-In-One loops start with "remember last selection" off and are timed from the A key; Area,
  All-In-One and Previous Area loops wait for the picker window (`wait_picker`) instead of sleeping.
