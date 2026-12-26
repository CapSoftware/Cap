#[cfg(target_os = "macos")]
mod macos_bench {
    use std::collections::{HashMap, HashSet};
    use std::hint::black_box;
    use std::time::Instant;

    use scap_targets::{
        Display, DisplayId, Window, WindowId, WindowImpl,
        bounds::LogicalPosition,
        platform::{MacosWindowGeometrySnapshot, MacosWindowSnapshot},
    };

    const ROUNDS: usize = 5;
    const ITERS_PER_ROUND: usize = 10;

    #[derive(Clone, Debug, PartialEq)]
    struct BenchWindowOption {
        id: WindowId,
        label: String,
        app: String,
        size: Option<(u32, u32)>,
        position: Option<(u64, u64)>,
        refresh_rate: Option<u64>,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct BenchHoveredWindow {
        id: WindowId,
        app_name: String,
        display_id: DisplayId,
        bounds: (u32, u32, u32, u32),
    }

    fn is_listable_macos_window(
        level: Option<i32>,
        owner_name: &str,
        bundle_identifier: Option<&str>,
        is_accessory_application: bool,
    ) -> bool {
        if owner_name == "Window Server" {
            return false;
        }
        if level == Some(0) {
            return true;
        }
        if is_accessory_application {
            return false;
        }
        level == Some(3)
            && bundle_identifier.is_some_and(|identifier| !identifier.starts_with("so.cap.desktop"))
    }

    fn cursor_position() -> Option<LogicalPosition> {
        let source = core_graphics::event_source::CGEventSource::new(
            core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
        )
        .ok()?;
        let event = core_graphics::event::CGEvent::new(source).ok()?;
        let loc = event.location();
        Some(LogicalPosition::new(loc.x, loc.y))
    }

    fn legacy_list_window_targets(
        own_pid: i32,
        fallback_label: Option<&str>,
    ) -> Vec<(BenchWindowOption, Window)> {
        Window::list()
            .into_iter()
            .filter_map(|window| {
                let label = window
                    .name()
                    .or_else(|| fallback_label.map(str::to_string))
                    .filter(|name| !name.trim().is_empty())?;
                let app = window.owner_name()?;
                if app == "Window Server" || window.raw_handle().owner_pid() == Some(own_pid) {
                    return None;
                }
                let level = window.raw_handle().level();
                let bundle_identifier = window.raw_handle().bundle_identifier();
                let is_accessory_application = matches!(level, Some(level) if level > 0)
                    && window.raw_handle().is_accessory_application();
                if !is_listable_macos_window(
                    level,
                    &app,
                    bundle_identifier.as_deref(),
                    is_accessory_application,
                ) {
                    return None;
                }
                Some((
                    BenchWindowOption {
                        id: window.id(),
                        label,
                        app,
                        size: window
                            .logical_size()
                            .map(|size| (size.width() as u32, size.height() as u32)),
                        position: window.display_relative_logical_bounds().map(|bounds| {
                            (
                                bounds.position().x().to_bits(),
                                bounds.position().y().to_bits(),
                            )
                        }),
                        refresh_rate: window
                            .display()
                            .map(|display| display.refresh_rate().to_bits()),
                    },
                    window,
                ))
            })
            .collect()
    }

    fn fast_list_window_targets(
        own_pid: i32,
        fallback_label: Option<&str>,
    ) -> Vec<(BenchWindowOption, MacosWindowSnapshot)> {
        WindowImpl::list_macos_snapshots()
            .into_iter()
            .filter_map(|snapshot| {
                let label = snapshot
                    .name
                    .as_deref()
                    .or(fallback_label)
                    .filter(|name| !name.trim().is_empty())?
                    .to_string();
                let app = snapshot.owner_name.clone()?;
                if app == "Window Server" || snapshot.owner_pid == Some(own_pid) {
                    return None;
                }
                let level = snapshot.level;
                let is_accessory_application =
                    matches!(level, Some(level) if level > 0) && snapshot.is_accessory_application;
                if !is_listable_macos_window(
                    level,
                    &app,
                    snapshot.bundle_identifier.as_deref(),
                    is_accessory_application,
                ) {
                    return None;
                }
                let option = BenchWindowOption {
                    id: snapshot.window.id(),
                    label,
                    app,
                    size: snapshot
                        .logical_size()
                        .map(|size| (size.width() as u32, size.height() as u32)),
                    position: snapshot.display_relative_logical_bounds.map(|bounds| {
                        (
                            bounds.position().x().to_bits(),
                            bounds.position().y().to_bits(),
                        )
                    }),
                    refresh_rate: snapshot.refresh_rate.map(f64::to_bits),
                };
                Some((option, snapshot))
            })
            .collect()
    }

    fn legacy_topmost_foreign_window_at_cursor(own_pid: i32) -> Option<WindowId> {
        let cursor = cursor_position()?;
        let mut candidates = Window::list()
            .into_iter()
            .filter_map(|window| {
                let bounds = window.raw_handle().logical_bounds()?;
                if !bounds.contains_point(cursor) {
                    return None;
                }
                let level = window.raw_handle().level()?;
                if level > 5 || window.raw_handle().owner_pid() == Some(own_pid) {
                    return None;
                }
                Some((window, level))
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
        candidates.into_iter().next().map(|(window, _)| window.id())
    }

    fn fast_topmost_foreign_window_at_cursor(own_pid: i32) -> Option<WindowId> {
        WindowImpl::topmost_window_at_cursor_excluding_pid(own_pid).map(|window| window.id())
    }

    fn hovered_from_window(window: &Window) -> Option<BenchHoveredWindow> {
        let bounds = window.display_relative_logical_bounds()?;
        Some(BenchHoveredWindow {
            id: window.id(),
            app_name: window.owner_name()?,
            display_id: window.display()?.id(),
            bounds: (
                (bounds.position().x() as f32).to_bits(),
                (bounds.position().y() as f32).to_bits(),
                (bounds.size().width() as f32).to_bits(),
                (bounds.size().height() as f32).to_bits(),
            ),
        })
    }

    fn hovered_from_geom(snapshot: &MacosWindowGeometrySnapshot) -> Option<BenchHoveredWindow> {
        let bounds = snapshot.display_relative_logical_bounds?;
        Some(BenchHoveredWindow {
            id: snapshot.window.id(),
            app_name: snapshot.owner_name.clone()?,
            display_id: snapshot.display_id()?,
            bounds: (
                (bounds.position().x() as f32).to_bits(),
                (bounds.position().y() as f32).to_bits(),
                (bounds.size().width() as f32).to_bits(),
                (bounds.size().height() as f32).to_bits(),
            ),
        })
    }

    fn legacy_prefetch_window_stacks(
        displays: &[DisplayId],
        own_pid: i32,
    ) -> HashMap<String, Vec<BenchHoveredWindow>> {
        displays
            .iter()
            .map(|display| {
                let mut windows: Vec<_> = Window::list()
                    .into_iter()
                    .filter_map(|window| {
                        let level = window.raw_handle().level()?;
                        if level > 5 || window.raw_handle().owner_pid() == Some(own_pid) {
                            return None;
                        }
                        let hovered = hovered_from_window(&window)?;
                        (&hovered.display_id == display).then_some((hovered, level))
                    })
                    .collect();
                windows.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
                (
                    display.to_string(),
                    windows.into_iter().map(|(window, _)| window).collect(),
                )
            })
            .collect()
    }

    fn fast_prefetch_window_stacks(
        displays: &[DisplayId],
        own_pid: i32,
    ) -> HashMap<String, Vec<BenchHoveredWindow>> {
        let mut per_display: Vec<(&DisplayId, Vec<(BenchHoveredWindow, i32)>)> = displays
            .iter()
            .map(|display| (display, Vec::new()))
            .collect();
        for snapshot in WindowImpl::list_macos_geometry_snapshots() {
            let Some(level) = snapshot.level else {
                continue;
            };
            if level > 5 || snapshot.owner_pid == Some(own_pid) {
                continue;
            }
            let Some(hovered) = hovered_from_geom(&snapshot) else {
                continue;
            };
            if let Some((_, bucket)) = per_display
                .iter_mut()
                .find(|(display, _)| **display == hovered.display_id)
            {
                bucket.push((hovered, level));
            }
        }
        per_display
            .into_iter()
            .map(|(display, mut windows)| {
                windows.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
                (
                    display.to_string(),
                    windows.into_iter().map(|(window, _)| window).collect(),
                )
            })
            .collect()
    }

    fn legacy_all_window_icons() -> usize {
        Window::list()
            .into_iter()
            .filter_map(|window| window.app_icon())
            .map(|bytes| bytes.len())
            .sum()
    }

    fn fast_all_window_icons() -> usize {
        WindowImpl::list_macos_snapshots()
            .into_iter()
            .filter_map(|snapshot| snapshot.app_icon_arc())
            .map(|bytes| bytes.len())
            .sum()
    }

    fn median(samples: &[f64]) -> f64 {
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    }

    fn min_val(samples: &[f64]) -> f64 {
        samples.iter().copied().fold(f64::INFINITY, f64::min)
    }

    fn measure_batch<T>(iters: usize, mut f: impl FnMut() -> T) -> f64 {
        let start = Instant::now();
        for _ in 0..iters {
            black_box(f());
        }
        (start.elapsed().as_secs_f64() * 1000.0) / iters as f64
    }

    fn run_interleaved<T, U>(
        name: &str,
        iters: usize,
        mut before: impl FnMut() -> T,
        mut after: impl FnMut() -> U,
    ) {
        black_box(before());
        black_box(after());

        let mut before_rounds = Vec::with_capacity(ROUNDS);
        let mut after_rounds = Vec::with_capacity(ROUNDS);

        for round in 0..ROUNDS {
            if round % 2 == 0 {
                before_rounds.push(measure_batch(iters, &mut before));
                after_rounds.push(measure_batch(iters, &mut after));
            } else {
                after_rounds.push(measure_batch(iters, &mut after));
                before_rounds.push(measure_batch(iters, &mut before));
            }
        }

        let before_med = median(&before_rounds);
        let after_med = median(&after_rounds);
        let speedup = before_med / after_med;
        println!(
            "{name:<48} before={before_med:7.3} ms (min={:.3})  after={after_med:7.3} ms (min={:.3})  speedup={speedup:6.2}x",
            min_val(&before_rounds),
            min_val(&after_rounds),
        );
        println!("  before_rounds_ms={before_rounds:.3?}");
        println!("  after_rounds_ms ={after_rounds:.3?}");
    }

    pub fn run() {
        let own_pid = std::process::id() as i32;
        let displays: Vec<DisplayId> = Display::list().into_iter().map(|d| d.id()).collect();
        let initial_snapshots = WindowImpl::list_macos_snapshots();
        let live_windows = initial_snapshots.len();
        let titled_windows = initial_snapshots
            .iter()
            .filter(|s| s.name.as_deref().is_some_and(|n| !n.trim().is_empty()))
            .count();
        let unique_pids: HashSet<i32> = initial_snapshots
            .iter()
            .filter_map(|s| s.owner_pid)
            .collect();
        let listable_if_titled = initial_snapshots
            .iter()
            .filter(|s| {
                s.owner_name.as_deref().is_some_and(|app| {
                    app != "Window Server"
                        && s.owner_pid != Some(own_pid)
                        && is_listable_macos_window(
                            s.level,
                            app,
                            s.bundle_identifier.as_deref(),
                            matches!(s.level, Some(l) if l > 0) && s.is_accessory_application,
                        )
                })
            })
            .count();

        println!(
            "Environment: live_windows={live_windows} unique_pids={} displays={} titled_windows={titled_windows} listable_if_titled={listable_if_titled} rounds={ROUNDS} iters_per_round={ITERS_PER_ROUND}",
            unique_pids.len(),
            displays.len()
        );

        let before_opts: Vec<_> = legacy_list_window_targets(own_pid, Some("fallback"))
            .into_iter()
            .map(|(o, _)| o)
            .collect();
        let after_opts: Vec<_> = fast_list_window_targets(own_pid, Some("fallback"))
            .into_iter()
            .map(|(o, _)| o)
            .collect();
        assert_eq!(before_opts, after_opts, "list_window_targets parity failed");

        let before_hover = legacy_topmost_foreign_window_at_cursor(own_pid);
        let after_hover = fast_topmost_foreign_window_at_cursor(own_pid);
        assert_eq!(before_hover, after_hover, "hover parity failed");

        let before_stacks = legacy_prefetch_window_stacks(&displays, own_pid);
        let after_stacks = fast_prefetch_window_stacks(&displays, own_pid);
        assert_eq!(
            before_stacks, after_stacks,
            "prefetch_window_stacks parity failed"
        );

        assert_eq!(
            legacy_all_window_icons(),
            fast_all_window_icons(),
            "all window icons byte sum parity failed"
        );
        println!("Parity check: ALL 4 workloads 100% identical.\n");

        run_interleaved(
            "list_window_targets_inner (full titled path)",
            ITERS_PER_ROUND,
            || legacy_list_window_targets(own_pid, Some("fallback")),
            || fast_list_window_targets(own_pid, Some("fallback")),
        );

        run_interleaved(
            "list_window_targets_inner (raw TCC env)",
            ITERS_PER_ROUND,
            || legacy_list_window_targets(own_pid, None),
            || fast_list_window_targets(own_pid, None),
        );

        run_interleaved(
            "topmost_foreign_window_at_cursor",
            ITERS_PER_ROUND,
            || legacy_topmost_foreign_window_at_cursor(own_pid),
            || fast_topmost_foreign_window_at_cursor(own_pid),
        );

        run_interleaved(
            "prefetch_window_stacks (all displays)",
            ITERS_PER_ROUND,
            || legacy_prefetch_window_stacks(&displays, own_pid),
            || fast_prefetch_window_stacks(&displays, own_pid),
        );

        run_interleaved(
            "all_window_icons (PID-deduped PNG sweep)",
            3,
            legacy_all_window_icons,
            fast_all_window_icons,
        );
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    macos_bench::run();
    #[cfg(not(target_os = "macos"))]
    eprintln!("macos_window_snapshot_bench requires macOS");
}
