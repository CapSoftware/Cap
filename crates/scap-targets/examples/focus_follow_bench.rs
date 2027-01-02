#[cfg(target_os = "macos")]
mod mac {
    use core_foundation::{
        base::FromVoid, dictionary::CFDictionary, number::CFNumber, string::CFString,
    };
    use core_graphics::window::{
        kCGNullWindowID, kCGWindowLayer, kCGWindowListOptionAll, kCGWindowNumber,
    };
    use scap_targets::{Window, WindowId};
    use std::{ffi::c_void, hint::black_box, str::FromStr, time::Instant};

    type Found = Option<((f64, f64, f64, f64), String, String)>;

    fn from_window(window: &Window) -> Found {
        let bounds = window.display_relative_logical_bounds()?;
        Some((
            (
                bounds.position().x(),
                bounds.position().y(),
                bounds.size().width(),
                bounds.size().height(),
            ),
            window.owner_name()?,
            window.display()?.id().to_string(),
        ))
    }

    fn before(id: &WindowId) -> Found {
        Window::from_id(id).as_ref().and_then(from_window)
    }

    fn after(id: &WindowId) -> Found {
        let (display, bounds, owner) = Window::from_id_direct(id)?.on_screen_placement()?;
        Some((
            (
                bounds.position().x(),
                bounds.position().y(),
                bounds.size().width(),
                bounds.size().height(),
            ),
            owner,
            display.id().to_string(),
        ))
    }

    fn all_windows() -> Vec<(u32, i32)> {
        let Some(windows) =
            core_graphics::window::copy_window_info(kCGWindowListOptionAll, kCGNullWindowID)
        else {
            return vec![];
        };
        windows
            .iter()
            .filter_map(|window| {
                let dict = unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };
                let number = unsafe {
                    dict.find(kCGWindowNumber)
                        .and_then(|v| CFNumber::from_void(*v).to_i64())
                }? as u32;
                let layer = unsafe {
                    dict.find(kCGWindowLayer)
                        .and_then(|v| CFNumber::from_void(*v).to_i32())
                }?;
                Some((number, layer))
            })
            .collect()
    }

    fn stats(samples: &mut [f64]) -> (f64, f64) {
        samples.sort_by(f64::total_cmp);
        (
            samples[samples.len() / 2],
            samples[(samples.len() as f64 * 0.95) as usize],
        )
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        if let [_, mode, count, target] = args.as_slice()
            && (mode == "before" || mode == "after")
        {
            let target = WindowId::from_str(target).expect("window id");
            let count: usize = count.parse().expect("count");
            for _ in 0..count {
                if mode == "before" {
                    black_box(before(black_box(&target)));
                } else {
                    black_box(after(black_box(&target)));
                }
            }
            return;
        }
        let rounds: usize = std::env::args()
            .nth(1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(201);
        let batch: usize = 20;

        let windows = all_windows();
        let listed = Window::list().len();
        let mut mismatches = 0;
        let mut desktop_elements = 0;
        let mut found_count = 0;
        for (number, layer) in &windows {
            let id = WindowId::from_str(&number.to_string()).expect("window id");
            let old = before(&id);
            found_count += usize::from(old.is_some());
            if old != after(&id) {
                if *layer < 0 {
                    desktop_elements += 1;
                } else {
                    mismatches += 1;
                    println!("lookup mismatch window={number} layer={layer}");
                }
            }
        }
        println!(
            "windows_total={} on_screen_listed={listed} found={found_count} mismatches={mismatches} desktop_element_differences={desktop_elements}",
            windows.len()
        );

        let target = std::env::args()
            .nth(2)
            .and_then(|v| WindowId::from_str(&v).ok())
            .or_else(|| {
                windows
                    .iter()
                    .filter(|(_, layer)| *layer == 0)
                    .map(|(number, _)| WindowId::from_str(&number.to_string()).unwrap())
                    .find(|id| before(id).is_some())
            })
            .expect("an on-screen layer-0 window");
        let found = before(&target);
        assert_eq!(found, after(&target));
        println!("target={target} found={found:?}");
        let w = Window::from_id_direct(&target).unwrap();
        let time = |name: &str, f: &dyn Fn()| {
            let mut s: Vec<f64> = (0..200)
                .map(|_| {
                    let t = Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1e6
                })
                .collect();
            let (m, p) = stats(&mut s);
            println!("part {name}: median={m:.1} p95={p:.1}");
        };
        time("list", &|| {
            black_box(Window::list());
        });
        time("on_screen_placement", &|| {
            black_box(w.on_screen_placement());
        });
        time("display", &|| {
            black_box(w.display().map(|d| d.id()));
        });
        time("logical_bounds", &|| {
            black_box(w.raw_handle().logical_bounds());
        });
        time("owner_name", &|| {
            black_box(w.owner_name());
        });

        let mut a = Vec::with_capacity(rounds);
        let mut b = Vec::with_capacity(rounds);
        for _ in 0..batch {
            black_box(before(&target));
            black_box(after(&target));
        }
        for round in 0..rounds {
            let order: [bool; 2] = if round % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            };
            for is_before in order {
                let started = Instant::now();
                for _ in 0..batch {
                    if is_before {
                        black_box(before(black_box(&target)));
                    } else {
                        black_box(after(black_box(&target)));
                    }
                }
                let us = started.elapsed().as_secs_f64() * 1e6 / batch as f64;
                if is_before { a.push(us) } else { b.push(us) }
            }
        }
        let (a50, a95) = stats(&mut a);
        let (b50, b95) = stats(&mut b);
        println!("before_us median={a50:.1} p95={a95:.1} rounds={rounds} batch={batch}");
        println!("after_us median={b50:.1} p95={b95:.1} rounds={rounds} batch={batch}");
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    mac::run();
}
