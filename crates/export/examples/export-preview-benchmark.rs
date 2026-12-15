use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Instant,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use cap_editor::EditorInstance;
use cap_export::preview::{
    ExportPreviewContext, ExportPreviewRenderOptions, ExportPreviewSettings,
    render_encoded_preview_with_editor, render_preview_with_editor,
};
use cap_project::{ProjectConfiguration, XY};

fn fixture_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CAP_PREVIEW_BENCH_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(
        "/private/var/folders/50/qqpphq513lg9mbzz_73g1xh00000gn/T/opencode/cap-preview-bench",
    )
}

fn ensure_fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let video = dir.join("display.mp4");
    if !video.exists() {
        let ffmpeg = [
            "/opt/homebrew/opt/ffmpeg@7/bin/ffmpeg",
            "/opt/homebrew/bin/ffmpeg",
        ]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .unwrap_or("ffmpeg");
        let status = Command::new(ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=60",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "30",
                "-g",
                "30",
                "-keyint_min",
                "30",
                "-sc_threshold",
                "0",
                "-bf",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-threads",
                "2",
            ])
            .arg(&video)
            .status()
            .unwrap();
        assert!(status.success());
    }

    let cursor_path = dir.join("cursor.json");
    if !cursor_path.exists() {
        let moves: Vec<_> = (0..180_000)
            .map(|index| {
                let time_ms = index as f64 * 20.0;
                let phase = time_ms / 1000.0;
                serde_json::json!({
                    "active_modifiers": [],
                    "cursor_id": "default",
                    "time_ms": time_ms,
                    "x": 0.5 + 0.4 * (phase * 0.7).sin(),
                    "y": 0.5 + 0.3 * (phase * 1.1).cos(),
                })
            })
            .collect();
        let clicks: Vec<_> = (0..360)
            .flat_map(|index| {
                let time_ms = index as f64 * 10_000.0 + 2_000.0;
                [
                    serde_json::json!({
                        "active_modifiers": [],
                        "cursor_num": 0,
                        "cursor_id": "default",
                        "time_ms": time_ms,
                        "down": true,
                    }),
                    serde_json::json!({
                        "active_modifiers": [],
                        "cursor_num": 0,
                        "cursor_id": "default",
                        "time_ms": time_ms + 80.0,
                        "down": false,
                    }),
                ]
            })
            .collect();
        std::fs::write(
            &cursor_path,
            serde_json::to_vec(&serde_json::json!({"moves": moves, "clicks": clicks})).unwrap(),
        )
        .unwrap();
    }

    let meta_path = dir.join("recording-meta.json");
    if !meta_path.exists() {
        std::fs::write(
            &meta_path,
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "preview benchmark",
                "segments": [{
                    "display": {"path": "display.mp4", "fps": 30},
                    "cursor": "cursor.json"
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    let config_path = dir.join("project-config.json");
    if !config_path.exists() {
        let segments: Vec<_> = (0..60)
            .map(|index| {
                let start = index as f64 * 60.0;
                serde_json::json!({
                    "recordingSegment": 0,
                    "start": start,
                    "end": start + 60.0,
                    "timescale": 1.0
                })
            })
            .collect();
        let text_segments: Vec<_> = (0..100)
            .map(|index| {
                let start = 10.0 + index as f64 * 35.0;
                serde_json::json!({"start": start, "end": start + 1.0, "layout": "fullscreen"})
            })
            .collect();
        let zoom_segments: Vec<_> = (0..60)
            .map(|index| {
                let start = 20.0 + index as f64 * 50.0;
                serde_json::json!({"start": start, "end": start + 8.0, "amount": 2.0, "mode": "auto"})
            })
            .collect();
        let captions: Vec<_> = (0..1000)
            .map(|index| {
                let start = index as f32 * 3.5;
                let words: Vec<_> = (0..10)
                    .map(|word| {
                        let word_start = start + word as f32 * 0.33;
                        serde_json::json!({
                            "text": "word",
                            "start": word_start,
                            "end": word_start + 0.3
                        })
                    })
                    .collect();
                serde_json::json!({
                    "id": format!("caption-{index}"),
                    "start": start,
                    "end": start + 3.3,
                    "text": "spoken words here",
                    "words": words
                })
            })
            .collect();
        let config = serde_json::json!({
            "timeline": {
                "segments": segments,
                "zoomSegments": zoom_segments,
                "textSegments": text_segments
            },
            "captions": {
                "segments": captions,
                "settings": {},
                "sourceTimed": true
            }
        });
        let parsed: ProjectConfiguration =
            serde_json::from_value(config).expect("benchmark project configuration");
        parsed.write(dir).unwrap();
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Legacy,
    Encoded(ExportPreviewRenderOptions),
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Encoded(options) if options.max_dimension.is_some() => "after",
            Self::Encoded(_) => "after_uncapped",
        }
    }
}

struct Sample {
    wall_ms: f64,
    cpu_ms: f64,
    background_ms: f64,
    ui_decode_ms: f64,
    jpeg: Vec<u8>,
    frame_render_ms: f64,
    width: u32,
    height: u32,
    image_width: u32,
    image_height: u32,
    cache_hit: bool,
    frame_key: u64,
}

fn process_cpu_ms() -> f64 {
    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `getrusage` initializes the provided `rusage` on success.
        let status = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
        if status != 0 {
            return 0.0;
        }
        // SAFETY: initialized by a successful `getrusage` call above.
        let usage = unsafe { usage.assume_init() };
        let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
        (seconds(usage.ru_utime) + seconds(usage.ru_stime)) * 1000.0
    }
    #[cfg(not(unix))]
    {
        0.0
    }
}

fn decode_proxy(jpeg: &[u8]) -> f64 {
    let started = Instant::now();
    let image = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    assert!(image.width() > 0 && image.height() > 0);
    elapsed
}

fn percentile(values: &[f64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

async fn bench_resolution(
    mode: Mode,
    editor: &Arc<EditorInstance>,
    project: &ProjectConfiguration,
    resolution: XY<u32>,
    label: &str,
) {
    let settings = ExportPreviewSettings {
        fps: 30,
        resolution_base: resolution,
        compression_bpp: 0.15,
        cursor_only: false,
        gif_quality: None,
    };
    let context = ExportPreviewContext::new();
    let call = |time: f64| {
        let editor = Arc::clone(editor);
        let project = project.clone();
        let context = &context;
        async move {
            let cpu_started = process_cpu_ms();
            match mode {
                Mode::Legacy => {
                    let started = Instant::now();
                    let result = render_preview_with_editor(&editor, project, time, settings)
                        .await
                        .unwrap();
                    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let cpu_ms = process_cpu_ms() - cpu_started;
                    let b64_started = Instant::now();
                    let jpeg = STANDARD.decode(result.jpeg_base64.as_bytes()).unwrap();
                    let b64_ms = b64_started.elapsed().as_secs_f64() * 1000.0;
                    let jpeg_decode_ms = decode_proxy(&jpeg);
                    Sample {
                        wall_ms,
                        cpu_ms,
                        background_ms: wall_ms + b64_ms + jpeg_decode_ms,
                        ui_decode_ms: b64_ms + jpeg_decode_ms,
                        jpeg,
                        frame_render_ms: result.frame_render_time_ms,
                        width: result.actual_width,
                        height: result.actual_height,
                        image_width: result.actual_width,
                        image_height: result.actual_height,
                        cache_hit: false,
                        frame_key: 0,
                    }
                }
                Mode::Encoded(options) => {
                    let started = Instant::now();
                    let result = render_encoded_preview_with_editor(
                        context, &editor, project, time, settings, options,
                    )
                    .await
                    .unwrap();
                    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let cpu_ms = process_cpu_ms() - cpu_started;
                    let jpeg = result.jpeg.to_vec();
                    let jpeg_decode_ms = decode_proxy(&jpeg);
                    Sample {
                        wall_ms,
                        cpu_ms,
                        background_ms: wall_ms + jpeg_decode_ms,
                        ui_decode_ms: 0.0,
                        jpeg,
                        frame_render_ms: result.frame_render_time_ms,
                        width: result.actual_width,
                        height: result.actual_height,
                        image_width: result.image_width,
                        image_height: result.image_height,
                        cache_hit: result.cache_hit,
                        frame_key: result.frame_key,
                    }
                }
            }
        }
    };

    let cold = call(120.5).await;
    println!(
        "BENCH mode={} res={label} phase=cold wall_ms={:.2} background_ms={:.2} ui_decode_ms={:.2} frame_render_ms={:.2} jpeg_len={} dims={}x{} image={}x{} cache_hit={}",
        mode.label(),
        cold.wall_ms,
        cold.background_ms,
        cold.ui_decode_ms,
        cold.frame_render_ms,
        cold.jpeg.len(),
        cold.width,
        cold.height,
        cold.image_width,
        cold.image_height,
        cold.cache_hit
    );

    let unique_times: Vec<f64> = (0..16).map(|i| 300.0 + i as f64 * 173.37).collect();
    let mut scrub_rows = Vec::new();
    for &time in &unique_times {
        scrub_rows.push(call(time).await);
    }
    let scrub_wall: Vec<_> = scrub_rows.iter().map(|s| s.wall_ms).collect();
    let scrub_cpu: Vec<_> = scrub_rows.iter().map(|s| s.cpu_ms).collect();
    let scrub_background: Vec<_> = scrub_rows.iter().map(|s| s.background_ms).collect();
    let scrub_render: Vec<_> = scrub_rows.iter().map(|s| s.frame_render_ms).collect();
    let scrub_ui: Vec<_> = scrub_rows.iter().map(|s| s.ui_decode_ms).collect();

    let repeat_time = 1777.25;
    let first_repeat = call(repeat_time).await;
    let mut repeat_rows = Vec::new();
    for _ in 0..8 {
        repeat_rows.push(call(repeat_time).await);
    }
    let repeat_wall: Vec<_> = repeat_rows.iter().map(|s| s.wall_ms).collect();
    let repeat_cpu: Vec<_> = repeat_rows.iter().map(|s| s.cpu_ms).collect();
    let repeat_background: Vec<_> = repeat_rows.iter().map(|s| s.background_ms).collect();
    let repeat_hits = repeat_rows.iter().filter(|s| s.cache_hit).count();
    println!(
        "BENCH mode={} res={label} phase=scrub_unique n={} wall_p50_ms={:.2} wall_p95_ms={:.2} cpu_p50_ms={:.2} cpu_p95_ms={:.2} background_p50_ms={:.2} background_p95_ms={:.2} render_p50_ms={:.2} render_p95_ms={:.2} ui_decode_p50_ms={:.2}",
        mode.label(),
        scrub_rows.len(),
        percentile(&scrub_wall, 0.5),
        percentile(&scrub_wall, 0.95),
        percentile(&scrub_cpu, 0.5),
        percentile(&scrub_cpu, 0.95),
        percentile(&scrub_background, 0.5),
        percentile(&scrub_background, 0.95),
        percentile(&scrub_render, 0.5),
        percentile(&scrub_render, 0.95),
        percentile(&scrub_ui, 0.5),
    );
    println!(
        "BENCH mode={} res={label} phase=repeat_same_time first_wall_ms={:.2} first_cpu_ms={:.2} first_render_ms={:.2} hit_count={repeat_hits}/8 hit_wall_p50_ms={:.2} hit_wall_p95_ms={:.2} hit_cpu_p50_ms={:.2} hit_cpu_p95_ms={:.2} hit_background_p50_ms={:.2} hit_background_p95_ms={:.2} ui_decode_p50_ms={:.2}",
        mode.label(),
        first_repeat.wall_ms,
        first_repeat.cpu_ms,
        first_repeat.frame_render_ms,
        percentile(&repeat_wall, 0.5),
        percentile(&repeat_wall, 0.95),
        percentile(&repeat_cpu, 0.5),
        percentile(&repeat_cpu, 0.95),
        percentile(&repeat_background, 0.5),
        percentile(&repeat_background, 0.95),
        percentile(&scrub_ui, 0.5),
    );

    let mut revisit_rows = Vec::new();
    for &time in unique_times.iter().rev() {
        revisit_rows.push(call(time).await);
    }
    let revisit_wall: Vec<_> = revisit_rows.iter().map(|s| s.wall_ms).collect();
    let revisit_cpu: Vec<_> = revisit_rows.iter().map(|s| s.cpu_ms).collect();
    let revisit_background: Vec<_> = revisit_rows.iter().map(|s| s.background_ms).collect();
    let revisit_hits = revisit_rows.iter().filter(|s| s.cache_hit).count();
    println!(
        "BENCH mode={} res={label} phase=revisit_scrub n={} hit_count={revisit_hits}/{} wall_p50_ms={:.2} wall_p95_ms={:.2} cpu_p50_ms={:.2} cpu_p95_ms={:.2} background_p50_ms={:.2} background_p95_ms={:.2}",
        mode.label(),
        revisit_rows.len(),
        revisit_rows.len(),
        percentile(&revisit_wall, 0.5),
        percentile(&revisit_wall, 0.95),
        percentile(&revisit_cpu, 0.5),
        percentile(&revisit_cpu, 0.95),
        percentile(&revisit_background, 0.5),
        percentile(&revisit_background, 0.95),
    );

    let jpeg = &scrub_rows[0].jpeg;
    let mut decode_times = Vec::new();
    let mut b64_times = Vec::new();
    for _ in 0..5 {
        let b64 = STANDARD.encode(jpeg);
        let started = Instant::now();
        let decoded = STANDARD.decode(b64.as_bytes()).unwrap();
        b64_times.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(decoded.len(), jpeg.len());
        let started = Instant::now();
        let image = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
        decode_times.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(
            (image.width(), image.height()),
            (scrub_rows[0].image_width, scrub_rows[0].image_height)
        );
    }
    let stats = context.cache_stats();
    println!(
        "BENCH mode={} res={label} phase=ui_decode_proxy jpeg_bytes={} base64_decode_p50_ms={:.3} jpeg_decode_p50_ms={:.3} cache_hits={} cache_misses={} cache_entries={} cache_bytes={} sample_frame_key={}",
        mode.label(),
        jpeg.len(),
        percentile(&b64_times, 0.5),
        percentile(&decode_times, 0.5),
        stats.hits,
        stats.misses,
        stats.entries,
        stats.bytes,
        scrub_rows[0].frame_key,
    );
}

#[tokio::main]
async fn main() {
    let mode = match std::env::args().nth(1).as_deref() {
        Some("after") => Mode::Encoded(ExportPreviewRenderOptions::display()),
        Some("after_uncapped") => Mode::Encoded(ExportPreviewRenderOptions {
            max_dimension: None,
            use_cache: true,
        }),
        Some("after_nocache") => Mode::Encoded(ExportPreviewRenderOptions {
            max_dimension: Some(cap_export::preview::DISPLAY_PREVIEW_MAX_DIMENSION),
            use_cache: false,
        }),
        _ => Mode::Legacy,
    };
    let dir = fixture_dir();
    ensure_fixture(&dir);
    let editor = EditorInstance::new(dir.clone(), |_| {}, Box::new(|_, _| {}), None)
        .await
        .unwrap();
    for segment in editor.segment_medias.iter() {
        segment.audio.get().await.unwrap();
        segment.system_audio.get().await.unwrap();
    }
    let project = editor.project_config.1.borrow().clone();
    bench_resolution(mode, &editor, &project, XY::new(1920, 1080), "1080p").await;
    bench_resolution(mode, &editor, &project, XY::new(3840, 2160), "4k").await;
    editor.dispose().await;
}
