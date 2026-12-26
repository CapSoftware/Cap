use super::*;

pub(super) fn rows(count: usize) -> Vec<RecordingRow> {
    (0..count)
        .map(|index| RecordingRow {
            item: RecordingItem {
                path: PathBuf::from(format!("/library/recording-{index}.cap")),
                mode: if index % 3 == 0 {
                    RecordingMode::Instant
                } else {
                    RecordingMode::Studio
                },
                status: library::RecordingStatus::Complete,
                upload: None,
                clip_count: (index % 4 + 1) as u32,
                pretty_name: format!("Recording {index}: weekly product walkthrough"),
                sharing: Some(format!("https://cap.so/s/recording-{index}")),
                sort_time_millis: index as f64 * 60_000.,
                thumbnail: None,
                thumbnail_version: None,
                audio_only: false,
            },
            thumbnail: (index % 5 != 0).then(|| {
                Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                    image::RgbaImage::from_pixel(256, 144, image::Rgba([80, 110, 150, 255])),
                )]))
            }),
            thumbnail_stale: false,
        })
        .collect()
}

#[cfg(test)]
#[gpui::test]
#[ignore = "manual library frame benchmark"]
fn benchmark_library_frames(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        SignIn::init(cx);
        crate::theme::init(AppTheme::Light, cx);
    });
    let handle = cx.open_window(
        gpui::size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)),
        |window, cx| SettingsWindow::new(Page::Recordings, window, cx),
    );
    for count in [20, 200, 500, 1000] {
        handle
            .update(cx, |view, _, cx| {
                view.recordings.items = Some(rows(count));
                view.recordings.search = "Recording".into();
                cx.notify();
            })
            .unwrap();
        let list = handle
            .update(cx, |view, _, _| view.recordings.list.clone())
            .unwrap();
        for scrolling in [false, true] {
            let mut samples = Vec::new();
            for iteration in 0..120 {
                let before = list.logical_scroll_top();
                let delta = if iteration == 0 {
                    1_000_000.
                } else if !scrolling {
                    0.
                } else if count == 20 && ((iteration - 1) / 10) % 2 == 1 {
                    43.
                } else {
                    -43.
                };
                let elapsed = cx.update(|cx| frame(handle, iteration, delta, cx));
                if iteration >= 20 {
                    if scrolling {
                        let after = list.logical_scroll_top();
                        assert_ne!(
                            (before.item_ix, before.offset_in_item),
                            (after.item_ix, after.offset_in_item),
                            "{count} recordings stopped scrolling at frame {iteration}"
                        );
                    }
                    samples.push(elapsed.as_secs_f64() * 1e6);
                }
            }
            crate::draw_bench::report(
                "library-bench",
                &format!(
                    "{count} recordings {}",
                    if scrolling { "scroll" } else { "hover" }
                ),
                &mut samples,
            );
        }
    }
}

fn frame(
    handle: gpui::WindowHandle<SettingsWindow>,
    iteration: usize,
    delta: f32,
    cx: &mut gpui::App,
) -> Duration {
    handle
        .update(cx, |_, window, cx| {
            let position = gpui::point(px(400. + (iteration % 90) as f32), px(400.));
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                cx,
            );
            if delta != 0. {
                window.dispatch_event(
                    gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                        position,
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta))),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            window.refresh();
        })
        .unwrap();
    crate::draw_bench::timed_draw(handle.into(), cx).unwrap()
}
