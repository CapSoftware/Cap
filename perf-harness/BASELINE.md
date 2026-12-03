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
| combined | window, aio, text | | | third job still running |

Growth: no file-handle or window leak (fds 60 -> 65, windows flat on both). Threads: combined steps
to 37-55 in the first 25 captures then stays flat (pools), base 14-18. **Memory: combined Area loop
RSS 103 -> 598 MB at capture 200 and 799 MB at 400** (base peak 180 MB); it then falls under VM
memory pressure, so freed vs compressed is unknown. Card windows are destroyed and recreated on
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
