# Phase 3 candidates (ranked)

Code refs are on shots064/all 030cedf545. "Measured" = harness numbers (BASELINE.md, hosted macOS VM,
same-box A/B); "read" = from the code, not yet timed on its own.

## Speed

1. **Cards on screen slow the next capture (combined regression, measured).** With a card visible
   the picker's freeze grab takes 184-269 ms instead of 26-40 ms (it hides the cards and waits
   before grabbing, the INT-capture-05 fix), so shortcut -> picker is 300 ms vs base 71. Fullscreen
   with a card up pays hide + 150 ms settle: release -> file 231 vs base 62, -> clipboard 321 vs 74.
   Fix: keep cards out of the grab with capture exclusion (macOS `NSWindowSharingNone`, already used
   for content protection in `app_windows.rs`; Windows `WDA_EXCLUDEFROMCAPTURE` in
   `platform/windows/capture_exclusion.rs`) instead of hide-and-wait. Expected: -170 to -250 ms on
   every capture taken while a card is up. Risk: medium (frozen still must not show cards; demos).
   Files: `capture_overlay/mod.rs` (freeze open), `screenshot_card`,
   `app_windows.rs::prepare_for_screenshot_capture`, `recordings_overlay`.
2. **Skip the 150 ms settle when the pixels come from the frozen frame or a window-only grab**
   (measured + read). `screenshot.rs::capture_without_overlays` sleeps 150 ms whenever a picker was
   closed. With Freeze on (the default) Area is cut from `options.frozen` and never reads the
   screen; `window_shot::capture` grabs one window by id. Measured Area: release -> capture start
   14 ms, -> bundle file 187 ms, so ~150 ms of it is this sleep. Expected -150 ms on Area, Window,
   All-In-One area, Timer. Risk: low (keep it for live grabs). File: `screenshot.rs`.
3. **Copy and Save reuse the captured pixels and bytes** (measured + read). Default clipboard format
   File + Image (macOS/Windows) makes `screenshot_output::copy_bundle` decode `original.png` again,
   encode an RGBA PNG for the image flavour, then encode the export format for the file flavour;
   `save_bundle` decodes and encodes once more. Copy + Save = 1 encode + 2 decodes + 3 encodes; base
   copied the PNG file as is. Measured Area release -> clipboard 248 vs base 208 (+40 ms on 200-700 px
   regions; the clipboard lands 45-75 ms after the file vs ~10 ms on base); larger on full 5K
   captures. Fix: pass the in-memory RGBA + bundle PNG bytes on; reuse the bytes when the format is
   PNG and pixels are untouched; encode the clipboard PNG as RGB when opaque (RGBA is +5% bytes,
   +30% encode time). Risk: medium. Files: `screenshot_output.rs`,
   `app_windows.rs::screenshot_finished`, `screenshot_export.rs::encode_rgba_png`.
4. **All-In-One: the A key takes 390 ms to start the capture** (measured; other modes 12-28 ms from
   release to capture start). Probably waits for the HUD to animate away before grabbing from a
   frozen frame. Expected about -300 ms. Risk: low-medium. File: `all_in_one.rs`.
5. **Start card and clipboard from pixels while the bundle PNG is written** (read). `deliver` waits
   for `write_bundle` before `screenshot_finished`. Risk: medium (card expects a file).
   File: `screenshot.rs::deliver`.
6a. **Memory growth in capture loops (measured, 2 runs):** combined peaks 1.2-1.7 GB (Area, Window,
   Fullscreen, Previous Area) vs base under 200 MB; Previous Area grows steadily +150 MB per 100
   captures. Find what each capture retains (card thumbnails/textures, frozen frames, history
   items, rendered previews). Risk: low to investigate; files: `screenshot_card/preview.rs`,
   `capture_overlay` frozen frames, `capture_history.rs`.
6b. **All-In-One captures a stale selection (measured, 42% / 7% of captures):** A pressed 200 ms after
   mouse-up captures a different, repeated rect. File: `all_in_one.rs` (selection hand-off).
6. **Memory with cards: +35 MB RSS for 5 cards vs base's stack** (153 vs 118 MB, measured). Check
   card thumbnails/textures kept at full size. Files: `screenshot_card/preview.rs`, `view.rs`.
7. **Drop the >8 MP Fast-compression rule** (read). The kernel PNG encoder is strip-parallel
   (33-92 ms on 4 MP here). Measure a 5K/6K capture first. Files: `screenshot.rs::write_png`,
   `screenshot_output/encode.rs::compression_for`.

## Size (measured, 15-image corpus, 4 vCPU Linux runner)

8. **WebP output: libwebp lossless instead of image-webp**: -43% vs Cap's PNG, -40% vs Cap's current
   WebP, pixel-exact, ~0.7 s per 4 MP at method 4. Risk: low (C dep on 3 OS).
   File: `screenshot_output/encode.rs` (WebP arm).
9. **PNG: background recompress (oxipng level 1-2) after the file is on disk**: -15% / -18%,
   pixel-exact, palette only when exact; 0.2 s (1080p UI) to 3 s (4 MP photo), so never on the
   capture path. Zopfli: no better than o2 at 30x time. Metadata stripping: 0 bytes to gain.
10. **Lossy**: mozjpeg 4:4:4 q93 matches Cap's JPEG q90 on 12/12 at only -4.7% (2-5x time): low
    value. Lossy WebP with sharp YUV matches it on 8/12 (UI and text, never photos) at -55% on the
    shared subset: worth a WebP quality option only with a photo guard. No HEIC in Cap; not evaluated.

## Quality

11. **Colour tagging** (read + chunk list): Cap PNGs carry no `iCCP`/`sRGB`; pixels are in the
    display's space and Convert to sRGB is off by default, so P3 captures read as sRGB elsewhere.
    Embed the display profile or convert + tag by default on macOS. Needs a P3 display to measure
    the shift. Files: `screenshot_output/encode.rs`, `screenshot.rs::write_png`.
