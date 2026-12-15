# Teleprompter playback word count

`TeleprompterWindow::advance` used to scan the script with
`split_whitespace().count()` on every 16 ms playback tick. The window now stores
the count when loading or editing the script. Playback still calculates speed
from the current scroll extent and words-per-minute setting on each tick.

The benchmark imports the production word-count, speed and position functions.
It compares the previous calculation (recount, speed, position) with the cached
calculation (read count, speed, position) in the same optimized binary. It does
not build two app revisions or measure GPUI layout, painting, scheduling, video
capture, exports, or total process CPU. The helper functions were extracted
without changing their implementations from upstream commit
`ab926cd3fcdbfd83e6f52e276f8e8ff03cf9153c`.

Run from the repository root without the native app's dependency tree:

```sh
rustc --edition=2024 -D warnings -C opt-level=3 -C lto=thin -C codegen-units=1 \
  apps/desktop-gpui/examples/teleprompter-playback-benchmark.rs \
  -o /tmp/cap-teleprompter-playback-benchmark
/tmp/cap-teleprompter-playback-benchmark
```

It also runs through Cargo from `apps/desktop-gpui` after native dependency setup:

```sh
cargo run --release --example teleprompter-playback-benchmark
```

Each case warms both paths for 1,000 ticks, then alternates A/B order over seven
rounds of 20,000 ticks per path. Inputs pass through `black_box` on every tick.
Script generation and cached-count initialization are outside the timed region.
Each paired run asserts identical final scroll positions. Medians follow.

Measured on Apple M5, 24 GiB RAM, macOS 27.0.1, rustc 1.99.1, using the standalone
command above with no concurrent builds. Units are microseconds per calculation.

| Script | Words | UTF-8 bytes | Before | Cached | Saved per tick |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty | 0 | 0 | 0.00480 | 0.00488 | Within noise |
| Short | 3 | 13 | 0.01635 | 0.00488 | 0.01147 |
| ASCII | 300 | 1,710 | 1.86880 | 0.00488 | 1.86392 |
| ASCII | 1,500 | 8,550 | 9.44278 | 0.00492 | 9.43786 |
| ASCII | 10,000 | 57,000 | 60.13596 | 0.00445 | 60.13151 |
| Unicode | 1,500 | 10,500 | 9.28351 | 0.00479 | 9.27872 |

The 1,500-word ASCII case removes about 0.59 ms of calculation per second at
62.5 ticks/second; the 10,000-word case removes about 3.76 ms/second. These are
extrapolations from this calculation benchmark, not measured whole-app CPU gains.
Ordinary short scripts save little absolute time. Editing now incurs one word
count per change, including while paused. Rendering can still dominate playback.

The pure helper tests can also run without native dependencies:

```sh
rustc --edition=2024 --test -D warnings \
  apps/desktop-gpui/src/teleprompter_window/playback.rs \
  -o /tmp/cap-teleprompter-playback-tests
/tmp/cap-teleprompter-playback-tests
```

The app's `teleprompter_window::tests` cover restored and appended scripts, text
input change events, Unicode separators, clearing text and stopping playback.
Run them with `cargo test -p cap-desktop-gpui --bin cap-gpui teleprompter_window`
from `apps/desktop-gpui` after native dependency setup.
