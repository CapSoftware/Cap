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
command above. Units are microseconds per calculation.

| Script | Words | UTF-8 bytes | Before | Cached | Saved per tick |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty | 0 | 0 | 0.00621 | 0.00635 | Within noise |
| Short | 3 | 13 | 0.02020 | 0.00634 | 0.01386 |
| ASCII | 300 | 1,710 | 2.41935 | 0.00634 | 2.41301 |
| ASCII | 1,500 | 8,550 | 10.10090 | 0.00541 | 10.09549 |
| ASCII | 10,000 | 57,000 | 70.60919 | 0.00490 | 70.60429 |
| Unicode | 1,500 | 10,500 | 10.18539 | 0.00489 | 10.18050 |

The 1,500-word ASCII case removes about 0.63 ms of calculation per second at
62.5 ticks/second; the 10,000-word case removes about 4.41 ms/second. These are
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
