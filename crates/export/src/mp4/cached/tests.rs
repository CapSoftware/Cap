use std::{
    collections::HashMap,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
};

use super::{
    CachedExportError, CachedExportOptions, PrepareOutcome,
    audio::load_export_audio,
    encoder::CacheEncoderMode,
    key::{
        BuildIdentity, FileIdentity, FileIdentityOutcome, KeyInputs, build_export_cache_plan,
        build_export_cache_plan_with_build_identity,
    },
    plan::{
        CacheRoom, ExportCachePlan, SegmentPlanEntry, build_plan_from_base, clip_inputs_from_base,
        try_plan_fast_without_gpu,
    },
    render::{
        ensure_cacheable, missing_run_window_and_preroll, render_segments_from_media,
        spawn_cache_writer,
    },
};
use crate::{
    ExporterBase,
    mp4::{
        ExportCompression, ExportFrame, ExportFramePayload, Mp4ExportSettings,
        export_render_to_channel,
    },
    segment_cache::{CacheKey, CachedAudioTrack, CachedPacket, CachedVideoSegment, SegmentCache},
};
use cap_editor::MusicTracks;
use cap_enc_ffmpeg::aac::AacStreamParams;
use cap_project::{CursorEvents, ProjectConfiguration, RecordingMeta, StudioRecordingMeta, XY};
use cap_rendering::{
    FrameSubstitution, HoverChanges, Nv12RenderedFrame, ProjectRecordingsMeta, RenderOptions,
    SegmentRecordings, SharedNv12Buffer, Video, export_segment_key::SegmentKeyClipInput,
};

use cap_project::{
    AspectRatio, AudioTrackSegment, BackgroundSource, BorderConfiguration, Camera3DBlur,
    Camera3DBlurMode, Camera3DProperties, Camera3DSegment, CameraPosition, CameraShape,
    CameraXPosition, CameraYPosition, CaptionSettings, CaptionTrackSegment, CaptionWord,
    ClipConfiguration, ClipOffsets, ClipTransition, ClipTransitionType, Crop, CursorClickEvent,
    CursorMoveEvent, CursorType, FrameConfiguration, FrameStyle, FrameTheme, GlideDirection,
    ImageSegment, KeyPressDisplay, KeyboardData, KeyboardSettings, KeyboardTrackSegment,
    MaskKeyframes, MaskKind, MaskScalarKeyframe, MaskSegment, MaskVectorKeyframe,
    NotchConfiguration, SceneMode, SceneSegment, ScreenEnhancement, ShadowConfiguration,
    ShapeArrowHead, ShapeKind, ShapeSegment, StyleOverrides, StyleSegment, TextAnimation,
    TextBackgroundStyle, TextLayout, TextSegment, TimelineConfiguration, TimelineSegment, ZoomMode,
    ZoomSegment,
};

fn empty_timeline(segments: Vec<TimelineSegment>) -> TimelineConfiguration {
    TimelineConfiguration {
        segments,
        transitions: Vec::new(),
        zoom_segments: Vec::new(),
        scene_segments: Vec::new(),
        mask_segments: Vec::new(),
        text_segments: Vec::new(),
        caption_segments: Vec::new(),
        keyboard_segments: Vec::new(),
        audio_segments: Vec::new(),
        style_segments: Vec::new(),
        image_segments: Vec::new(),
        shape_segments: Vec::new(),
        camera3d_segments: Vec::new(),
    }
}

fn make_text_segment(start: f64, end: f64, content: impl Into<String>) -> TextSegment {
    serde_json::from_value(serde_json::json!({
        "start": start,
        "end": end,
        "content": content.into(),
    }))
    .unwrap()
}

fn make_zoom_segment(start: f64, end: f64, amount: f64, mode: ZoomMode) -> ZoomSegment {
    ZoomSegment {
        start,
        end,
        amount,
        mode,
        glide_direction: GlideDirection::None,
        glide_speed: 0.5,
        instant_animation: false,
        instant_in: false,
        instant_out: false,
        edge_snap_ratio: 0.25,
        in_speed: 1.0,
        out_speed: 1.0,
        separate_transition_speeds: false,
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_usize(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper.max(1)
    }

    fn f64_range(&mut self, min: f64, max: f64) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
        min + unit * (max - min)
    }

    fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }
}

fn run_ffmpeg_ok(args: &[&str]) {
    let output = Command::new("ffmpeg").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "ffmpeg {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_test_png(path: &Path, r: u8, g: u8, b: u8) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut img = image::RgbaImage::new(32, 32);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([
            r.wrapping_add((x * 4) as u8),
            g.wrapping_add((y * 4) as u8),
            b,
            255,
        ]);
    }
    img.save(path).unwrap();
}

fn create_two_clip_project(dir: &Path, clip_secs: u32, fps: u32) {
    for clip_idx in 0..2usize {
        let seg_dir = dir.join(format!("content/segments/segment-{clip_idx}"));
        fs::create_dir_all(&seg_dir).unwrap();
        let display = seg_dir.join("display.mp4");
        let camera = seg_dir.join("camera.mp4");
        let cursor = seg_dir.join("cursor.json");
        let disp_src = if clip_idx == 0 {
            format!("testsrc2=size=160x120:rate={fps}:duration={clip_secs}")
        } else {
            format!("smptebars=size=160x120:rate={fps}:duration={clip_secs}")
        };
        let cam_src = if clip_idx == 0 {
            format!("color=c=blue:size=80x60:rate={fps}:duration={clip_secs}")
        } else {
            format!("color=c=green:size=80x60:rate={fps}:duration={clip_secs}")
        };
        run_ffmpeg_ok(&[
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &disp_src,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &fps.to_string(),
            display.to_str().unwrap(),
        ]);
        run_ffmpeg_ok(&[
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &cam_src,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &fps.to_string(),
            camera.to_str().unwrap(),
        ]);

        let mut moves = Vec::new();
        let mut clicks = Vec::new();
        for step in 0..(clip_secs * 10) {
            let t = f64::from(step) * 100.0;
            let frac = f64::from(step) / f64::from(clip_secs * 10);
            moves.push(CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "0".to_string(),
                time_ms: t,
                x: 0.15 + 0.7 * frac,
                y: 0.2 + 0.6 * ((frac * std::f64::consts::TAU).sin() * 0.5 + 0.5),
            });
            if step % 8 == 3 {
                clicks.push(CursorClickEvent {
                    active_modifiers: vec![],
                    cursor_num: 0,
                    cursor_id: "0".to_string(),
                    time_ms: t,
                    down: true,
                });
                clicks.push(CursorClickEvent {
                    active_modifiers: vec![],
                    cursor_num: 0,
                    cursor_id: "0".to_string(),
                    time_ms: t + 80.0,
                    down: false,
                });
            }
        }
        let events = CursorEvents { clicks, moves };
        fs::write(&cursor, serde_json::to_vec(&events).unwrap()).unwrap();
    }

    write_test_png(&dir.join("assets/overlay_a.png"), 220, 40, 40);
    write_test_png(&dir.join("assets/overlay_b.png"), 40, 200, 80);
    write_test_png(&dir.join("assets/bg_a.png"), 30, 60, 180);
    write_test_png(&dir.join("assets/bg_b.png"), 180, 90, 20);

    fs::write(
        dir.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Two clip cache test",
            "segments": [
                {
                    "display": { "path": "content/segments/segment-0/display.mp4", "fps": fps },
                    "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": fps },
                    "cursor": "content/segments/segment-0/cursor.json"
                },
                {
                    "display": { "path": "content/segments/segment-1/display.mp4", "fps": fps },
                    "camera": { "path": "content/segments/segment-1/camera.mp4", "fps": fps },
                    "cursor": "content/segments/segment-1/cursor.json"
                }
            ],
            "cursors": {},
            "status": { "status": "Complete" }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn base_two_clip_config(clip_secs: f64) -> ProjectConfiguration {
    ProjectConfiguration {
        clips: vec![
            ClipConfiguration {
                index: 0,
                offsets: ClipOffsets::default(),
                offsets_auto_calculated: false,
            },
            ClipConfiguration {
                index: 1,
                offsets: ClipOffsets::default(),
                offsets_auto_calculated: false,
            },
        ],
        timeline: Some(empty_timeline(vec![
            TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 0.0,
                end: clip_secs,
                ..Default::default()
            },
            TimelineSegment {
                recording_clip: 1,
                timescale: 1.0,
                start: 0.0,
                end: clip_secs,
                ..Default::default()
            },
        ])),
        ..Default::default()
    }
}

fn plan_for_config(
    base: &ExporterBase,
    config: &ProjectConfiguration,
    settings: Mp4ExportSettings,
) -> ExportCachePlan {
    try_plan_for_config(base, config, settings).expect("supported plan")
}

fn try_plan_for_config(
    base: &ExporterBase,
    config: &ProjectConfiguration,
    settings: Mp4ExportSettings,
) -> Option<ExportCachePlan> {
    let clips = clip_inputs_from_base(base);
    let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
        .segments
        .iter()
        .map(|s| s.audio_timing_repair)
        .collect();
    let inputs = KeyInputs {
        options: base.render_constants.options,
        is_software_adapter: base.render_constants.is_software_adapter,
        force_ffmpeg_decoder: settings.force_ffmpeg_decoder || base.force_ffmpeg_decoder,
        recording_meta: &base.recording_meta,
        studio_meta: &base.studio_meta,
        recordings: &base.recordings,
        project: config,
        clips: &clips,
        audio_timing_repairs: &repairs,
        audio_levels: base.render_constants.audio_levels(),
        cancelled: None,
    };
    build_export_cache_plan(settings, &inputs, true).unwrap()
}

fn hash_nv12_frame(frame: &Nv12RenderedFrame) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&frame.width.to_le_bytes());
    hasher.update(&frame.height.to_le_bytes());
    let width = frame.width as usize;
    let height = frame.height as usize;
    #[cfg(target_os = "macos")]
    if let Some(surface) = &frame.surface {
        let hash = surface
            .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                for row in 0..height {
                    let start = row * y_stride;
                    hasher.update(&y_plane[start..start + width]);
                }
                for row in 0..(height / 2) {
                    let start = row * uv_stride;
                    hasher.update(&uv_plane[start..start + width]);
                }
                *hasher.finalize().as_bytes()
            })
            .expect("lock NV12 surface planes");
        return hash;
    }
    let stride = frame.y_stride as usize;
    let bytes: &[u8] = &frame.data;
    for row in 0..height {
        let start = row * stride;
        hasher.update(&bytes[start..start + width]);
    }
    let uv_offset = stride * height;
    for row in 0..(height / 2) {
        let start = uv_offset + row * stride;
        hasher.update(&bytes[start..start + width]);
    }
    *hasher.finalize().as_bytes()
}

async fn render_all_nv12_hashes(
    base: &ExporterBase,
    config: &ProjectConfiguration,
    settings: Mp4ExportSettings,
) -> Vec<[u8; 32]> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Nv12RenderedFrame, u32)>(8);
    let render_segments = render_segments_from_media(&base.segments);
    let consumer = tokio::spawn(async move {
        let mut hashes = Vec::new();
        while let Some((frame, _progress_frame)) = rx.recv().await {
            let idx = frame.frame_number as usize;
            if hashes.len() <= idx {
                hashes.resize(idx + 1, [0u8; 32]);
            }
            hashes[idx] = hash_nv12_frame(&frame);
        }
        hashes
    });
    cap_rendering::render_video_to_channel_nv12(
        &base.render_constants,
        config,
        tx,
        &base.recording_meta,
        &base.studio_meta,
        render_segments,
        settings.fps,
        settings.resolution_base,
        &base.recordings,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    consumer.await.unwrap()
}

const _: fn(
    Mp4ExportSettings,
    crate::Mp4ExporterBase,
    crate::PreparedMp4Metadata,
    CachedExportOptions,
) = |settings, base, prepared, options| {
    fn assert_send(_: impl Send) {}
    assert_send(settings.prepare_segments(base, options.clone(), |_| true));
    assert_send(settings.export_prepared_metadata_cached(prepared, options, |_| true));
};

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn the_camera_mask_follows_both_clips_and_a_hidden_camera() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 4, 10);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let mut config = base_two_clip_config(4.0);
    config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
        segment_index: 1,
        kind: ClipTransitionType::CrossFade,
        duration: 1.8,
    }];
    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let mut moved = config.clone();
    moved.clips[0].offsets.camera = 0.1;
    let mut hidden = config.clone();
    let mut camera = config.camera.clone();
    camera.hide = true;
    hidden.timeline.as_mut().unwrap().style_segments = vec![StyleSegment {
        start: 1.0,
        end: 1.9,
        overrides: StyleOverrides {
            camera: Some(camera),
            ..Default::default()
        },
        ..Default::default()
    }];
    for (label, edited, without_mask, with_mask) in [
        ("moved", moved, vec![0, 1], vec![0, 1, 2]),
        ("hidden", hidden, vec![0], vec![0, 1]),
    ] {
        for (mode, expected) in [
            (cap_project::BackgroundBlurMode::Off, without_mask),
            (cap_project::BackgroundBlurMode::Light, with_mask),
        ] {
            let plan = |config: &ProjectConfiguration| {
                let mut config = config.clone();
                config.camera.background_blur.mode = mode;
                for style in &mut config.timeline.as_mut().unwrap().style_segments {
                    style
                        .overrides
                        .camera
                        .as_mut()
                        .unwrap()
                        .background_blur
                        .mode = mode;
                }
                plan_for_config(&base, &config, settings)
            };
            let (before, after) = (plan(&config), plan(&edited));
            assert_eq!(before.segments.len(), 4);
            let changed: Vec<usize> = (0..4)
                .filter(|&i| before.segments[i].key != after.segments[i].key)
                .collect();
            assert_eq!(changed, expected, "{label} {mode:?}");
        }
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn precision_edits_invalidate_only_expected_segments() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 4, 10);
    let base_config = base_two_clip_config(4.0);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(base_config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let baseline = plan_for_config(&base, &base_config, settings);
    assert_eq!(baseline.segments.len(), 4);

    let changed_indices = |other: &ExportCachePlan| -> Vec<usize> {
        baseline
            .segments
            .iter()
            .zip(&other.segments)
            .enumerate()
            .filter_map(|(i, (a, b))| (a.key != b.key).then_some(i))
            .collect()
    };

    let mut text_edit = base_config.clone();
    text_edit
        .timeline
        .as_mut()
        .unwrap()
        .text_segments
        .push(make_text_segment(4.4, 5.4, "Local text"));
    let text_plan = plan_for_config(&base, &text_edit, settings);
    assert_eq!(changed_indices(&text_plan), vec![2]);
    assert_eq!(text_plan.audio_key, baseline.audio_key);

    let mut mask_edit = base_config.clone();
    mask_edit
        .timeline
        .as_mut()
        .unwrap()
        .mask_segments
        .push(MaskSegment {
            start: 2.3,
            end: 3.5,
            track: 0,
            enabled: true,
            mask_type: MaskKind::Sensitive,
            center: XY::new(0.5, 0.5),
            size: XY::new(0.3, 0.3),
            feather: 0.1,
            opacity: 1.0,
            pixelation: 12.0,
            darkness: 0.4,
            fade_duration: 0.1,
            keyframes: Default::default(),
        });
    let mask_plan = plan_for_config(&base, &mask_edit, settings);
    assert_eq!(changed_indices(&mask_plan), vec![1]);
    assert_eq!(mask_plan.audio_key, baseline.audio_key);

    let mut zoom_edit = base_config.clone();
    zoom_edit
        .timeline
        .as_mut()
        .unwrap()
        .zoom_segments
        .push(make_zoom_segment(
            4.5,
            5.0,
            1.8,
            ZoomMode::Manual { x: 0.4, y: 0.4 },
        ));
    let zoom_plan = plan_for_config(&base, &zoom_edit, settings);
    let zoom_changed = changed_indices(&zoom_plan);
    assert!(zoom_changed.contains(&2));
    assert!(!zoom_changed.contains(&0));
    assert!(!zoom_changed.contains(&1));
    assert_eq!(zoom_plan.audio_key, baseline.audio_key);

    let mut audio_edit = base_config.clone();
    audio_edit.audio.mic_volume_db = 4.5;
    audio_edit.audio.system_volume_db = -3.0;
    audio_edit.audio.improve = true;
    audio_edit.cursor.click_sounds = true;
    audio_edit.clips[0].offsets.mic = 0.25;
    audio_edit
        .timeline
        .as_mut()
        .unwrap()
        .audio_segments
        .push(AudioTrackSegment {
            start: 1.0,
            end: 3.0,
            track: 0,
            path: "missing.wav".to_string(),
            name: None,
            enabled: true,
            trim_start: 0.0,
            volume_db: -2.0,
            fade_in: 0.1,
            fade_out: 0.1,
            duration: Some(2.0),
        });
    let audio_plan = plan_for_config(&base, &audio_edit, settings);
    assert!(
        changed_indices(&audio_plan).is_empty(),
        "audio-only edits must not invalidate any video segment"
    );
    assert_ne!(
        audio_plan.audio_key, baseline.audio_key,
        "audio-only edits must invalidate audio key"
    );

    let mut bg_edit = base_config.clone();
    bg_edit.background.source = BackgroundSource::Color {
        value: [20, 40, 200],
        alpha: 255,
    };
    let bg_plan = plan_for_config(&base, &bg_edit, settings);
    assert_eq!(changed_indices(&bg_plan), vec![0, 1, 2, 3]);
    assert_eq!(bg_plan.audio_key, baseline.audio_key);
}

fn apply_random_edit(
    config: &mut ProjectConfiguration,
    project_dir: &Path,
    rng: &mut XorShift64,
    category: usize,
) -> &'static str {
    let total_dur = config
        .timeline
        .as_ref()
        .map(|t| t.duration())
        .unwrap_or(6.0)
        .max(1.0);
    let rand_window = |rng: &mut XorShift64| -> (f64, f64) {
        let start = rng.f64_range(0.0, (total_dur - 0.6).max(0.1));
        let end = (start + rng.f64_range(0.4, 1.8)).min(total_dur);
        (start, end)
    };

    match category % 32 {
        0 => {
            config.background.source = match rng.range_usize(4) {
                0 => BackgroundSource::Color {
                    value: [
                        rng.range_usize(256) as u16,
                        rng.range_usize(256) as u16,
                        rng.range_usize(256) as u16,
                    ],
                    alpha: 255,
                },
                1 => BackgroundSource::Gradient {
                    from: [rng.range_usize(256) as u16, 40, 120],
                    to: [20, rng.range_usize(256) as u16, 220],
                    angle: rng.range_usize(360) as u16,
                    noise_intensity: Some(rng.f64_range(0.0, 0.3) as f32),
                    noise_scale: Some(2.0),
                    animated: Some(rng.bool()),
                    animation_speed: Some(1.0),
                },
                2 => BackgroundSource::Image {
                    path: Some(
                        project_dir
                            .join(if rng.bool() {
                                "assets/bg_a.png"
                            } else {
                                "assets/bg_b.png"
                            })
                            .to_string_lossy()
                            .into_owned(),
                    ),
                },
                _ => BackgroundSource::Color {
                    value: [255, 255, 255],
                    alpha: 255,
                },
            };
            "background.source"
        }
        1 => {
            config.background.padding = rng.f64_range(0.0, 24.0);
            config.background.rounding = rng.f64_range(0.0, 30.0);
            config.background.blur = rng.f64_range(0.0, 20.0);
            config.background.shadow = rng.f64_range(0.0, 80.0) as f32;
            "background.layout"
        }
        2 => {
            config.background.border = if rng.bool() {
                Some(BorderConfiguration {
                    enabled: true,
                    width: rng.f64_range(1.0, 8.0) as f32,
                    color: [rng.range_usize(256) as u16, 120, 220],
                    opacity: rng.f64_range(30.0, 100.0) as f32,
                })
            } else {
                None
            };
            config.background.frame = if rng.bool() {
                Some(FrameConfiguration {
                    style: match rng.range_usize(4) {
                        0 => FrameStyle::MacOS,
                        1 => FrameStyle::Windows,
                        2 => FrameStyle::Browser,
                        _ => FrameStyle::None,
                    },
                    theme: if rng.bool() {
                        FrameTheme::Dark
                    } else {
                        FrameTheme::Light
                    },
                    url: format!("cap.so/{}", rng.range_usize(100)),
                    title: format!("Title {}", rng.range_usize(100)),
                })
            } else {
                None
            };
            config.background.notch = if rng.bool() {
                Some(NotchConfiguration {
                    enabled: true,
                    x: None,
                    width: None,
                    height: None,
                })
            } else {
                None
            };
            "background.chrome"
        }
        3 => {
            config.camera.hide = rng.bool();
            config.camera.mirror = rng.bool();
            config.camera.size = rng.f64_range(15.0, 45.0) as f32;
            config.camera.rounding = rng.f64_range(0.0, 100.0) as f32;
            config.camera.shape = if rng.bool() {
                CameraShape::Square
            } else {
                CameraShape::Source
            };
            config.camera.position = CameraPosition {
                x: if rng.bool() {
                    CameraXPosition::Left
                } else {
                    CameraXPosition::Right
                },
                y: if rng.bool() {
                    CameraYPosition::Top
                } else {
                    CameraYPosition::Bottom
                },
            };
            "camera.global"
        }
        4 => {
            config.cursor.hide = rng.bool();
            config.cursor.hide_when_idle = rng.bool();
            config.cursor.size = rng.range_usize(150) as u32 + 80;
            config.cursor.raw = rng.bool();
            config.cursor.motion_blur = rng.f64_range(0.0, 0.8) as f32;
            config.cursor.use_svg = rng.bool();
            config.cursor.base_rotation = rng.f64_range(-20.0, 20.0) as f32;
            config.cursor.set_cursor_type(match rng.range_usize(4) {
                0 => CursorType::Auto,
                1 => CursorType::Pointer,
                2 => CursorType::Circle,
                _ => CursorType::MacOS,
            });
            config.cursor.ripple.enabled = rng.bool();
            "cursor.global"
        }
        5 => {
            config.color_correction.screen.intensity = 1.0;
            config.color_correction.screen.exposure = rng.f64_range(-0.5, 0.5) as f32;
            config.color_correction.screen.contrast = rng.f64_range(-0.4, 0.4) as f32;
            config.color_correction.screen.saturation = rng.f64_range(-0.5, 0.5) as f32;
            config.color_correction.screen.grain = if rng.bool() {
                rng.f64_range(0.0, 0.4) as f32
            } else {
                0.0
            };
            config.color_correction.camera.exposure = rng.f64_range(-0.4, 0.4) as f32;
            config.color_correction.grade_cursor = rng.bool();
            "color_correction"
        }
        6 => {
            config.screen_motion_blur = rng.f64_range(0.0, 0.8) as f32;
            config.screen_enhancement = ScreenEnhancement {
                enabled: rng.bool(),
                strength: rng.f64_range(0.2, 0.8) as f32,
            };
            "screen_motion_and_enhance"
        }
        7 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.text_segments.is_empty() {
                tl.text_segments.remove(0);
            } else {
                let mut seg =
                    make_text_segment(start, end, format!("Txt {}", rng.range_usize(1000)));
                seg.font_size = rng.f64_range(24.0, 64.0) as f32;
                seg.color = format!(
                    "#{:02x}{:02x}ff",
                    rng.range_usize(256),
                    rng.range_usize(256)
                );
                seg.background_style = match rng.range_usize(3) {
                    0 => TextBackgroundStyle::Box,
                    1 => TextBackgroundStyle::Pill,
                    _ => TextBackgroundStyle::Highlight,
                };
                tl.text_segments.push(seg);
            }
            "timeline.text_segments"
        }
        8 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.zoom_segments.is_empty() {
                tl.zoom_segments.clear();
            } else {
                let mut z = make_zoom_segment(
                    start,
                    end,
                    rng.f64_range(1.2, 2.2),
                    if rng.bool() {
                        ZoomMode::Auto
                    } else {
                        ZoomMode::Manual {
                            x: rng.f64_range(0.2, 0.8) as f32,
                            y: rng.f64_range(0.2, 0.8) as f32,
                        }
                    },
                );
                z.glide_direction = if rng.bool() {
                    GlideDirection::None
                } else {
                    GlideDirection::Right
                };
                z.glide_speed = 0.4;
                z.instant_animation = rng.bool();
                tl.zoom_segments = vec![z];
            }
            "timeline.zoom_segments"
        }
        9 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.mask_segments.is_empty() {
                tl.mask_segments.remove(0);
            } else {
                tl.mask_segments.push(MaskSegment {
                    start,
                    end,
                    track: 0,
                    enabled: true,
                    mask_type: if rng.bool() {
                        MaskKind::Sensitive
                    } else {
                        MaskKind::Highlight
                    },
                    center: XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)),
                    size: XY::new(rng.f64_range(0.15, 0.4), rng.f64_range(0.15, 0.4)),
                    feather: rng.f64_range(0.0, 0.2),
                    opacity: rng.f64_range(0.4, 1.0),
                    pixelation: rng.f64_range(4.0, 20.0),
                    darkness: rng.f64_range(0.0, 0.8),
                    fade_duration: 0.1,
                    keyframes: Default::default(),
                });
            }
            "timeline.mask_segments"
        }
        10 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.shape_segments.is_empty() {
                tl.shape_segments.remove(0);
            } else {
                tl.shape_segments.push(ShapeSegment {
                    start,
                    end,
                    kind: match rng.range_usize(6) {
                        0 => ShapeKind::Arrow,
                        1 => ShapeKind::Line,
                        2 => ShapeKind::Rectangle,
                        3 => ShapeKind::Ellipse,
                        4 => ShapeKind::Highlight,
                        _ => ShapeKind::Badge,
                    },
                    from: XY::new(rng.f64_range(0.1, 0.4), rng.f64_range(0.1, 0.4)),
                    to: XY::new(rng.f64_range(0.5, 0.9), rng.f64_range(0.5, 0.9)),
                    stroke_width: rng.f64_range(2.0, 10.0) as f32,
                    arrow_head: ShapeArrowHead::Filled,
                    number: (rng.range_usize(9) + 1) as u32,
                    ..Default::default()
                });
            }
            "timeline.shape_segments"
        }
        11 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.scene_segments.is_empty() {
                tl.scene_segments.clear();
            } else {
                tl.scene_segments = vec![SceneSegment {
                    start,
                    end,
                    mode: match rng.range_usize(4) {
                        0 => SceneMode::CameraOnly,
                        1 => SceneMode::HideCamera,
                        2 => SceneMode::SplitScreen,
                        _ => SceneMode::Floating,
                    },
                    split_layout: None,
                    transition_in: 0.2,
                    transition_out: 0.2,
                }];
            }
            "timeline.scene_segments"
        }
        12 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.image_segments.is_empty() {
                tl.image_segments.remove(0);
            } else {
                tl.image_segments.push(ImageSegment {
                    start,
                    end,
                    path: if rng.bool() {
                        "assets/overlay_a.png".to_string()
                    } else {
                        "assets/overlay_b.png".to_string()
                    },
                    center: XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)),
                    size: XY::new(0.25, 0.25),
                    opacity: rng.f64_range(0.5, 1.0) as f32,
                    rotation: rng.f64_range(-30.0, 30.0) as f32,
                    ..Default::default()
                });
            }
            "timeline.image_segments"
        }
        13 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.style_segments.is_empty() {
                tl.style_segments.clear();
            } else {
                let mut bg = config.background.clone();
                bg.source = BackgroundSource::Color {
                    value: [rng.range_usize(256) as u16, 180, 40],
                    alpha: 255,
                };
                bg.padding = rng.f64_range(4.0, 20.0);
                tl.style_segments = vec![StyleSegment {
                    start,
                    end,
                    overrides: StyleOverrides {
                        background: Some(bg),
                        ..Default::default()
                    },
                    ..Default::default()
                }];
            }
            "timeline.style_segments"
        }
        14 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.camera3d_segments.is_empty() {
                tl.camera3d_segments.clear();
            } else {
                tl.camera3d_segments = vec![Camera3DSegment {
                    start,
                    end,
                    enabled: true,
                    properties: Camera3DProperties {
                        tilt_x: rng.f64_range(-15.0, 15.0),
                        tilt_y: rng.f64_range(-15.0, 15.0),
                        zoom: rng.f64_range(0.9, 1.3),
                        ..Default::default()
                    },
                    blur: Camera3DBlur {
                        mode: if rng.bool() {
                            Camera3DBlurMode::Radial
                        } else {
                            Camera3DBlurMode::None
                        },
                        strength: 0.3,
                        ..Default::default()
                    },
                    tracks: Default::default(),
                    transition_in: 0.2,
                    transition_out: 0.2,
                }];
            }
            "timeline.camera3d_segments"
        }
        15 => {
            let (start, end) = rand_window(rng);
            let settings = CaptionSettings {
                enabled: true,
                size: rng.range_usize(30) as u32 + 24,
                color: format!(
                    "#ff{:02x}{:02x}",
                    rng.range_usize(256),
                    rng.range_usize(256)
                ),
                ..Default::default()
            };
            config.captions = Some(cap_project::CaptionsData {
                segments: vec![],
                settings,
                source_timed: false,
            });
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.caption_segments.is_empty() {
                tl.caption_segments.remove(0);
            } else {
                let mid = (start + end) * 0.5;
                tl.caption_segments.push(CaptionTrackSegment {
                    id: format!("cap-{}", rng.range_usize(1000)),
                    start,
                    end,
                    text: format!("Hello {}", rng.range_usize(100)),
                    words: vec![
                        CaptionWord {
                            text: "Hello".to_string(),
                            start: start as f32,
                            end: mid as f32,
                        },
                        CaptionWord {
                            text: "world".to_string(),
                            start: mid as f32,
                            end: end as f32,
                        },
                    ],
                    fade_duration_override: None,
                    linger_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                });
            }
            "timeline.caption_segments"
        }
        16 => {
            let (start, end) = rand_window(rng);
            let settings = KeyboardSettings {
                enabled: true,
                style: if rng.bool() {
                    "auto".to_string()
                } else {
                    "classic".to_string()
                },
                ..Default::default()
            };
            config.keyboard = Some(KeyboardData { settings });
            let tl = config.timeline.as_mut().unwrap();
            if rng.bool() && !tl.keyboard_segments.is_empty() {
                tl.keyboard_segments.remove(0);
            } else {
                tl.keyboard_segments.push(KeyboardTrackSegment {
                    id: format!("kb-{}", rng.range_usize(1000)),
                    start,
                    end,
                    display_text: format!("Cmd+{}", (b'A' + (rng.range_usize(26) as u8)) as char),
                    keys: vec![KeyPressDisplay {
                        key: "Cmd".to_string(),
                        time_offset: 0.0,
                    }],
                    fade_duration_override: None,
                    position_override: None,
                    color_override: rng.bool().then(|| "#ff5500".to_string()),
                    background_color_override: None,
                    font_size_override: None,
                    uppercase_override: None,
                });
            }
            "timeline.keyboard_segments"
        }
        17 => {
            let tl = config.timeline.as_mut().unwrap();
            let timescale = match rng.range_usize(3) {
                0 => 1.0,
                1 => 1.25,
                _ => 0.85,
            };
            let trim_start = rng.f64_range(0.0, 0.5);
            let trim_end = rng.f64_range(2.2, 3.0);
            tl.segments = vec![
                TimelineSegment {
                    recording_clip: 0,
                    timescale,
                    start: trim_start,
                    end: trim_end,
                    hide_cursor: Some(rng.bool()),
                    ..Default::default()
                },
                TimelineSegment {
                    recording_clip: 1,
                    timescale: 1.0,
                    start: 0.0,
                    end: 3.0,
                    hide_cursor: Some(rng.bool()),
                    ..Default::default()
                },
            ];
            tl.transitions.clear();
            "timeline.segments_speed_cut"
        }
        18 => {
            let tl = config.timeline.as_mut().unwrap();
            if tl.segments.len() >= 2 {
                if rng.bool() {
                    let kinds = ClipTransitionType::ALL;
                    let kind = kinds[rng.range_usize(kinds.len())];
                    tl.transitions = vec![ClipTransition {
                        segment_index: 1,
                        kind,
                        duration: rng.f64_range(0.2, 0.6),
                    }];
                } else {
                    tl.transitions.clear();
                }
            }
            "timeline.transitions"
        }
        19 => {
            config.audio.mic_volume_db = rng.f64_range(-12.0, 12.0) as f32;
            config.audio.system_volume_db = rng.f64_range(-12.0, 12.0) as f32;
            config.audio.improve = rng.bool();
            config.audio.mute = rng.bool();
            config.cursor.click_sounds = rng.bool();
            config.clips[0].offsets.mic = rng.f64_range(-0.3, 0.3) as f32;
            "audio_only"
        }
        20 => {
            config.clips[0].offsets.camera = rng.f64_range(-0.2, 0.2) as f32;
            config.clips[1].offsets.camera = rng.f64_range(-0.2, 0.2) as f32;
            "clips.camera_offset"
        }
        21 => {
            config.background.display_position = if rng.bool() {
                Some(XY::new(
                    rng.f64_range(0.35, 0.65),
                    rng.f64_range(0.35, 0.65),
                ))
            } else {
                None
            };
            "background.display_position"
        }
        22 => {
            config.camera.scale_during_zoom = rng.f64_range(0.5, 1.0) as f32;
            config.camera.shadow = rng.f64_range(0.0, 80.0) as f32;
            "camera.zoom_and_shadow"
        }
        23 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            tl.audio_segments.push(AudioTrackSegment {
                start,
                end,
                track: 0,
                path: "bg.wav".to_string(),
                name: None,
                enabled: true,
                trim_start: 0.0,
                volume_db: rng.f64_range(-10.0, 0.0) as f32,
                fade_in: 0.1,
                fade_out: 0.1,
                duration: Some(end - start),
            });
            "timeline.audio_segments"
        }
        24 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            let mut seg = make_text_segment(start, end, format!("Split {}", rng.range_usize(100)));
            seg.layout = match rng.range_usize(3) {
                0 => TextLayout::Fullscreen,
                1 => TextLayout::SplitLeft,
                _ => TextLayout::SplitRight,
            };
            tl.text_segments.push(seg);
            "timeline.text_takeover"
        }
        25 => {
            config.cursor.tension = rng.f64_range(200.0, 600.0) as f32;
            config.cursor.friction = rng.f64_range(30.0, 90.0) as f32;
            config.cursor.mass = rng.f64_range(1.0, 5.0) as f32;
            "cursor.spring"
        }
        26 => {
            config.screen_movement_spring.stiffness = rng.f64_range(120.0, 320.0) as f32;
            config.screen_movement_spring.damping = rng.f64_range(20.0, 60.0) as f32;
            "screen_movement_spring"
        }
        27 => {
            config.background.crop = if rng.bool() {
                Some(Crop {
                    position: XY::new(10, 10),
                    size: XY::new(130, 96),
                })
            } else {
                None
            };
            config.background.inset = rng.range_usize(12) as u32;
            config.background.advanced_shadow = if rng.bool() {
                Some(ShadowConfiguration {
                    size: rng.f64_range(4.0, 20.0) as f32,
                    opacity: rng.f64_range(20.0, 80.0) as f32,
                    blur: rng.f64_range(2.0, 14.0) as f32,
                })
            } else {
                None
            };
            config.aspect_ratio = match rng.range_usize(3) {
                0 => None,
                1 => Some(AspectRatio::Wide),
                _ => Some(AspectRatio::Square),
            };
            "background.crop_inset_aspect"
        }
        28 => {
            config.camera.manual_position = if rng.bool() {
                Some(XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)))
            } else {
                None
            };
            config.camera.zoom_size = if rng.bool() {
                Some(rng.f64_range(35.0, 65.0) as f32)
            } else {
                None
            };
            "camera.manual_and_zoom_size"
        }
        29 => {
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            tl.mask_segments.push(MaskSegment {
                start,
                end,
                track: 0,
                enabled: true,
                mask_type: MaskKind::Sensitive,
                center: XY::new(0.4, 0.4),
                size: XY::new(0.25, 0.25),
                feather: 0.08,
                opacity: 0.9,
                pixelation: 14.0,
                darkness: 0.3,
                fade_duration: 0.1,
                keyframes: MaskKeyframes {
                    position: vec![
                        MaskVectorKeyframe {
                            time: start,
                            x: 0.3,
                            y: 0.3,
                        },
                        MaskVectorKeyframe {
                            time: end,
                            x: 0.7,
                            y: 0.7,
                        },
                    ],
                    size: vec![],
                    intensity: vec![MaskScalarKeyframe {
                        time: (start + end) * 0.5,
                        value: rng.f64_range(4.0, 24.0),
                    }],
                },
            });
            let mut seg = make_text_segment(start, end, format!("Glow {}", rng.range_usize(100)));
            seg.stroke_width = rng.f64_range(0.0, 4.0) as f32;
            seg.glow = rng.f64_range(0.0, 0.8) as f32;
            seg.gradient_color = rng.bool().then(|| "#00ffcc".to_string());
            seg.animation_in = if rng.bool() {
                TextAnimation::SlideUp
            } else {
                TextAnimation::Fade
            };
            seg.animation_out = TextAnimation::Fade;
            tl.text_segments.push(seg);
            "mask_keyframes_and_text_fx"
        }
        30 => {
            config.camera_picture = if rng.bool() {
                Some("assets/overlay_a.png".to_string())
            } else {
                None
            };
            let (start, end) = rand_window(rng);
            let tl = config.timeline.as_mut().unwrap();
            let mut cam = config.camera.clone();
            cam.size = rng.f64_range(20.0, 40.0) as f32;
            let mut cur = config.cursor.clone();
            cur.size = rng.range_usize(100) as u32 + 100;
            tl.style_segments = vec![StyleSegment {
                start,
                end,
                overrides: StyleOverrides {
                    background: None,
                    camera: Some(cam),
                    cursor: Some(cur),
                    camera_only_padding: Some(rng.f64_range(0.0, 15.0)),
                },
                ..Default::default()
            }];
            "camera_picture_and_style_cam_cursor"
        }
        _ => {
            let tl = config.timeline.as_mut().unwrap();
            if tl.text_segments.len() > 2 {
                tl.text_segments.truncate(1);
            }
            if tl.mask_segments.len() > 2 {
                tl.mask_segments.truncate(1);
            }
            if tl.shape_segments.len() > 2 {
                tl.shape_segments.truncate(1);
            }
            if tl.image_segments.len() > 2 {
                tl.image_segments.truncate(1);
            }
            if tl.caption_segments.len() > 2 {
                tl.caption_segments.truncate(1);
            }
            if tl.keyboard_segments.len() > 2 {
                tl.keyboard_segments.truncate(1);
            }
            if tl.audio_segments.len() > 2 {
                tl.audio_segments.truncate(1);
            }
            "prune_overlays"
        }
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn soundness_fuzz_equal_key_implies_bit_identical_nv12() {
    let edits: usize = std::env::var("CAP_CACHE_FUZZ_EDITS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(32);
    run_soundness_fuzz(XY::new(160, 120), edits, 0x00C0_FFEE_5EED_CAFE, "small").await;
}

#[cfg(target_os = "macos")]
fn measure_ssim_psnr(
    distorted: &Path,
    reference: &Path,
    stats_dir: &Path,
    label: &str,
) -> (f64, f64, f64, f64) {
    let ssim_log = stats_dir.join(format!("{label}_ssim.log"));
    let psnr_log = stats_dir.join(format!("{label}_psnr.log"));
    let filter = format!(
        "[0:v][1:v]ssim=stats_file={};[0:v][1:v]psnr=stats_file={}",
        ssim_log.display(),
        psnr_log.display()
    );
    run_ffmpeg_ok(&[
        "-v",
        "error",
        "-i",
        distorted.to_str().unwrap(),
        "-i",
        reference.to_str().unwrap(),
        "-lavfi",
        &filter,
        "-f",
        "null",
        "-",
    ]);
    let mut ssim_vals = Vec::new();
    for line in fs::read_to_string(&ssim_log).unwrap().lines() {
        if let Some(part) = line.split("All:").nth(1)
            && let Some(num) = part.split_whitespace().next()
            && let Ok(v) = num.parse::<f64>()
        {
            ssim_vals.push(v);
        }
    }
    let mut psnr_vals = Vec::new();
    for line in fs::read_to_string(&psnr_log).unwrap().lines() {
        if let Some(part) = line.split("psnr_avg:").nth(1)
            && let Some(num) = part.split_whitespace().next()
            && let Ok(v) = num.parse::<f64>()
            && v.is_finite()
        {
            psnr_vals.push(v);
        }
    }
    assert!(!ssim_vals.is_empty() && !psnr_vals.is_empty());
    let ssim_mean = ssim_vals.iter().sum::<f64>() / ssim_vals.len() as f64;
    let ssim_min = ssim_vals.iter().copied().fold(f64::INFINITY, f64::min);
    let psnr_mean = psnr_vals.iter().sum::<f64>() / psnr_vals.len() as f64;
    let psnr_min = psnr_vals.iter().copied().fold(f64::INFINITY, f64::min);
    (ssim_mean, ssim_min, psnr_mean, psnr_min)
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn videotoolbox_stitched_ssim_and_psnr_match_fresh_against_lossless() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 15);
    let config = base_two_clip_config(3.0);
    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };

    let render_base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("dummy.mp4"))
            .build(),
    )
    .await
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Nv12RenderedFrame, u32)>(8);
    let raw_nv12_path = dir.path().join("lossless.nv12");
    let raw_writer_path = raw_nv12_path.clone();
    let writer = tokio::spawn(async move {
        let mut out = std::io::BufWriter::new(fs::File::create(&raw_writer_path).unwrap());
        let mut dims = (0u32, 0u32);
        while let Some((frame, _)) = rx.recv().await {
            dims = (frame.width, frame.height);
            let w = frame.width as usize;
            let h = frame.height as usize;
            if let Some(surface) = &frame.surface {
                surface
                    .with_locked_planes(|y, ys, uv, uvs| {
                        for r in 0..h {
                            out.write_all(&y[r * ys..r * ys + w]).unwrap();
                        }
                        for r in 0..(h / 2) {
                            out.write_all(&uv[r * uvs..r * uvs + w]).unwrap();
                        }
                    })
                    .unwrap();
            } else {
                let s = frame.y_stride as usize;
                let data: &[u8] = &frame.data;
                for r in 0..h {
                    out.write_all(&data[r * s..r * s + w]).unwrap();
                }
                for r in 0..(h / 2) {
                    out.write_all(&data[s * h + r * s..s * h + r * s + w])
                        .unwrap();
                }
            }
        }
        out.flush().unwrap();
        dims
    });
    cap_rendering::render_video_to_channel_nv12(
        &render_base.render_constants,
        &config,
        tx,
        &render_base.recording_meta,
        &render_base.studio_meta,
        render_segments_from_media(&render_base.segments),
        settings.fps,
        settings.resolution_base,
        &render_base.recordings,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let (w, h) = writer.await.unwrap();
    let lossless_path = dir.path().join("lossless.mkv");
    let size_arg = format!("{w}x{h}");
    run_ffmpeg_ok(&[
        "-v",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "nv12",
        "-s",
        &size_arg,
        "-r",
        "15",
        "-color_range",
        "tv",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-i",
        raw_nv12_path.to_str().unwrap(),
        "-c:v",
        "ffv1",
        lossless_path.to_str().unwrap(),
    ]);

    let build = |out: PathBuf| {
        let project = project.clone();
        let config = config.clone();
        async move {
            Box::pin(
                ExporterBase::builder(project)
                    .with_config(config)
                    .with_force_ffmpeg_decoder(true)
                    .with_output_path(out)
                    .build_for_mp4(Default::default()),
            )
            .await
            .unwrap()
        }
    };

    let fresh_path =
        Box::pin(settings.export_prepared(build(dir.path().join("vt_fresh.mp4")).await, |_| true))
            .await
            .unwrap();

    let cache_dir = dir.path().join("vt_cache");
    let cache = SegmentCache::open(cache_dir.clone(), 128 * 1024 * 1024).unwrap();
    let opts = CachedExportOptions {
        cache,
        turbo: false,
    };
    Box::pin(settings.export_prepared_cached(
        build(dir.path().join("vt_seed.mp4")).await,
        opts.clone(),
        |_| true,
    ))
    .await
    .unwrap();

    let mut vsegs: Vec<PathBuf> = fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("vseg"))
        .collect();
    vsegs.sort();
    assert_eq!(vsegs.len(), 3);
    fs::remove_file(&vsegs[1]).unwrap();

    let stitched_path = Box::pin(settings.export_prepared_cached(
        build(dir.path().join("vt_stitched.mp4")).await,
        opts,
        |_| true,
    ))
    .await
    .unwrap();

    let (fresh_ssim_mean, fresh_ssim_min, fresh_psnr_mean, fresh_psnr_min) =
        measure_ssim_psnr(&fresh_path, &lossless_path, dir.path(), "vt_fresh");
    let (stitch_ssim_mean, stitch_ssim_min, stitch_psnr_mean, stitch_psnr_min) =
        measure_ssim_psnr(&stitched_path, &lossless_path, dir.path(), "vt_stitched");

    eprintln!(
        "VT QUALITY vs LOSSLESS: fresh(ssim_mean={fresh_ssim_mean:.6}, ssim_min={fresh_ssim_min:.6}, psnr_mean={fresh_psnr_mean:.3}dB, psnr_min={fresh_psnr_min:.3}dB) vs stitched(ssim_mean={stitch_ssim_mean:.6}, ssim_min={stitch_ssim_min:.6}, psnr_mean={stitch_psnr_mean:.3}dB, psnr_min={stitch_psnr_min:.3}dB)"
    );
    assert!(
        stitch_ssim_mean >= fresh_ssim_mean - 0.005,
        "stitched mean SSIM {stitch_ssim_mean} worse than fresh {fresh_ssim_mean}"
    );
    assert!(
        stitch_ssim_min >= fresh_ssim_min - 0.015,
        "stitched worst-frame SSIM {stitch_ssim_min} worse than fresh {fresh_ssim_min}"
    );
    assert!(
        stitch_psnr_mean >= fresh_psnr_mean - 0.5,
        "stitched mean PSNR {stitch_psnr_mean} worse than fresh {fresh_psnr_mean}"
    );
    assert!(
        stitch_psnr_min >= fresh_psnr_min - 1.5,
        "stitched worst-frame PSNR {stitch_psnr_min} worse than fresh {fresh_psnr_min}"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn build_identity_changes_all_video_and_audio_keys() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 10);
    let config = base_two_clip_config(3.0);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let bin_a = dir.path().join("cap-build-a");
    let bin_b = dir.path().join("cap-build-b");
    fs::write(&bin_a, b"cap binary v1 contents").unwrap();
    fs::write(&bin_b, b"cap binary v2 contents with shader update").unwrap();
    let id_a = BuildIdentity::from_path(&bin_a).expect("build id A");
    let id_b = BuildIdentity::from_path(&bin_b).expect("build id B");
    assert!(BuildIdentity::from_path(&dir.path().join("missing-bin")).is_none());
    assert!(BuildIdentity::from_path(dir.path()).is_none());

    let clips = clip_inputs_from_base(&base);
    let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
        .segments
        .iter()
        .map(|s| s.audio_timing_repair)
        .collect();
    let inputs = KeyInputs {
        options: base.render_constants.options,
        is_software_adapter: base.render_constants.is_software_adapter,
        force_ffmpeg_decoder: settings.force_ffmpeg_decoder || base.force_ffmpeg_decoder,
        recording_meta: &base.recording_meta,
        studio_meta: &base.studio_meta,
        recordings: &base.recordings,
        project: &config,
        clips: &clips,
        audio_timing_repairs: &repairs,
        audio_levels: base.render_constants.audio_levels(),
        cancelled: None,
    };

    let plan_a = build_export_cache_plan_with_build_identity(settings, &inputs, true, Some(&id_a))
        .unwrap()
        .expect("plan A");
    let plan_b = build_export_cache_plan_with_build_identity(settings, &inputs, true, Some(&id_b))
        .unwrap()
        .expect("plan B");

    assert!(!plan_a.segments.is_empty());
    assert_eq!(plan_a.segments.len(), plan_b.segments.len());
    for (i, (seg_a, seg_b)) in plan_a.segments.iter().zip(&plan_b.segments).enumerate() {
        assert_ne!(
            seg_a.key, seg_b.key,
            "segment {i} key must differ across build identities"
        );
    }
    assert_ne!(
        plan_a.audio_key, plan_b.audio_key,
        "audio key must differ across build identities"
    );

    let missing =
        build_export_cache_plan_with_build_identity(settings, &inputs, true, None).unwrap();
    assert!(
        missing.is_none(),
        "missing build identity must be Unsupported"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn force_ffmpeg_decoder_changes_all_video_keys() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 10);
    let config = base_two_clip_config(3.0);
    let settings_hw = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let settings_ffmpeg = Mp4ExportSettings {
        force_ffmpeg_decoder: true,
        ..settings_hw
    };
    let base_hw = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(false)
            .with_output_path(dir.path().join("out_hw.mp4"))
            .build(),
    )
    .await
    .unwrap();
    let base_ffmpeg = Box::pin(
        ExporterBase::builder(project)
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out_ff.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let plan_hw = plan_for_config(&base_hw, &config, settings_hw);
    let plan_settings_ff = plan_for_config(&base_hw, &config, settings_ffmpeg);
    let plan_builder_ff = plan_for_config(&base_ffmpeg, &config, settings_hw);

    assert!(!plan_hw.segments.is_empty());
    assert_eq!(plan_hw.segments.len(), plan_settings_ff.segments.len());
    assert_eq!(plan_hw.segments.len(), plan_builder_ff.segments.len());
    for (i, ((hw, sff), bff)) in plan_hw
        .segments
        .iter()
        .zip(&plan_settings_ff.segments)
        .zip(&plan_builder_ff.segments)
        .enumerate()
    {
        assert_ne!(
            hw.key, sff.key,
            "segment {i} key must differ when settings.force_ffmpeg_decoder changes"
        );
        assert_eq!(
            sff.key, bff.key,
            "segment {i} key must match when force_ffmpeg_decoder is set via settings or builder"
        );
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn non_regular_and_unreadable_media_files_return_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 10);
    let config = base_two_clip_config(3.0);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let make_plan = |studio_meta: &StudioRecordingMeta| {
        let clips = clip_inputs_from_base(&base);
        let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
            .segments
            .iter()
            .map(|s| s.audio_timing_repair)
            .collect();
        let inputs = KeyInputs {
            options: base.render_constants.options,
            is_software_adapter: base.render_constants.is_software_adapter,
            force_ffmpeg_decoder: true,
            recording_meta: &base.recording_meta,
            studio_meta,
            recordings: &base.recordings,
            project: &config,
            clips: &clips,
            audio_timing_repairs: &repairs,
            audio_levels: base.render_constants.audio_levels(),
            cancelled: None,
        };
        build_export_cache_plan(settings, &inputs, true).unwrap()
    };

    assert!(make_plan(&base.studio_meta).is_some());

    let fake_dir = project.join("not-a-file-dir");
    fs::create_dir_all(&fake_dir).unwrap();
    let fake_rel = "not-a-file-dir";

    for field in ["display", "camera", "cursor", "mic"] {
        let mut mutated = base.studio_meta.clone();
        if let StudioRecordingMeta::MultipleSegments { inner } = &mut mutated {
            match field {
                "display" => inner.segments[0].display.path = fake_rel.into(),
                "camera" => {
                    inner.segments[0].camera.as_mut().unwrap().path = fake_rel.into();
                }
                "cursor" => inner.segments[0].cursor = Some(fake_rel.into()),
                "mic" => {
                    inner.segments[0].mic = Some(
                        serde_json::from_value(serde_json::json!({ "path": fake_rel })).unwrap(),
                    );
                }
                _ => unreachable!(),
            }
        }
        assert!(
            make_plan(&mutated).is_none(),
            "directory at {field} path must return Unsupported"
        );
    }

    let mut missing_optional = base.studio_meta.clone();
    if let StudioRecordingMeta::MultipleSegments { inner } = &mut missing_optional {
        inner.segments[0].cursor = Some("does-not-exist-cursor.json".into());
    }
    assert!(
        make_plan(&missing_optional).is_some(),
        "missing optional cursor file may remain hashed as absent"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let unreadable = project.join("unreadable-cursor.json");
        fs::write(&unreadable, b"{}").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        let can_still_open = fs::File::open(&unreadable).is_ok();
        if !can_still_open {
            assert_eq!(
                FileIdentity::read_file(&unreadable),
                FileIdentityOutcome::Unsupported
            );
            let mut mutated = base.studio_meta.clone();
            if let StudioRecordingMeta::MultipleSegments { inner } = &mut mutated {
                inner.segments[0].cursor = Some("unreadable-cursor.json".into());
            }
            assert!(
                make_plan(&mutated).is_none(),
                "unreadable file must return Unsupported instead of hashing zeros"
            );
        }
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

fn hash_export_frame(frame: &ExportFrame) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&frame.width.to_le_bytes());
    hasher.update(&frame.height.to_le_bytes());
    let width = frame.width as usize;
    let height = frame.height as usize;
    match &frame.payload {
        ExportFramePayload::Cpu(bytes) => {
            let stride = frame.y_stride as usize;
            for row in 0..height {
                let start = row * stride;
                hasher.update(&bytes[start..start + width]);
            }
            let uv_offset = stride * height;
            for row in 0..(height / 2) {
                let start = uv_offset + row * stride;
                hasher.update(&bytes[start..start + width]);
            }
            *hasher.finalize().as_bytes()
        }
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(surface) => surface
            .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                for row in 0..height {
                    let start = row * y_stride;
                    hasher.update(&y_plane[start..start + width]);
                }
                for row in 0..(height / 2) {
                    let start = row * uv_stride;
                    hasher.update(&uv_plane[start..start + width]);
                }
                *hasher.finalize().as_bytes()
            })
            .expect("lock export NV12 surface planes"),
    }
}

async fn render_export_channel_hashes(
    base: &ExporterBase,
    config: &ProjectConfiguration,
    settings: Mp4ExportSettings,
    window: Option<cap_rendering::FrameWindows>,
    preroll: u32,
) -> Vec<[u8; 32]> {
    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
    let consumer = tokio::task::spawn_blocking(move || {
        let mut hashes = Vec::new();
        for frame in frame_rx {
            let Some(local_idx) = frame.frame_number.checked_sub(preroll) else {
                continue;
            };
            let idx = local_idx as usize;
            if hashes.len() <= idx {
                hashes.resize(idx + 1, [0u8; 32]);
            }
            hashes[idx] = hash_export_frame(&frame);
        }
        hashes
    });
    Box::pin(export_render_to_channel(
        &base.render_constants,
        config,
        frame_tx,
        &base.recording_meta,
        &base.studio_meta,
        render_segments_from_media(&base.segments),
        settings.fps,
        settings.resolution_base,
        &base.recordings,
        window,
        None,
        None,
        |_| true,
        None,
    ))
    .await
    .unwrap();
    consumer.await.unwrap()
}

async fn run_soundness_fuzz(resolution_base: XY<u32>, edits: usize, seed: u64, label: &str) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 10);
    let mut config = base_two_clip_config(3.0);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base,
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    type SeenEntry = (usize, String, ProjectConfiguration, Vec<[u8; 32]>);
    let mut seen: HashMap<CacheKey, SeenEntry> = HashMap::new();
    let mut rng = XorShift64::new(seed);
    let mut total_segments_checked = 0usize;
    let mut equal_key_verifications = 0usize;

    let check_state = |config: &ProjectConfiguration,
                       plan: &ExportCachePlan,
                       frame_hashes: &[[u8; 32]],
                       seen: &mut HashMap<CacheKey, SeenEntry>,
                       total_segments_checked: &mut usize,
                       equal_key_verifications: &mut usize,
                       edit_idx: usize,
                       edit_name: &str| {
        for (seg_idx, seg) in plan.segments.iter().enumerate() {
            *total_segments_checked += 1;
            let end = (seg.end_frame as usize).min(frame_hashes.len());
            let start = (seg.start_frame as usize).min(end);
            let seg_hashes = frame_hashes[start..end].to_vec();
            if let Some((prev_edit, prev_name, prev_cfg, prev_hashes)) = seen.get(&seg.key) {
                *equal_key_verifications += 1;
                if prev_hashes != &seg_hashes {
                    let diff_frames: Vec<usize> = prev_hashes
                        .iter()
                        .zip(&seg_hashes)
                        .enumerate()
                        .filter_map(|(i, (a, b))| (a != b).then_some(start + i))
                        .collect();
                    return Some((
                        edit_idx,
                        edit_name.to_string(),
                        *prev_edit,
                        prev_name.clone(),
                        seg_idx,
                        seg.start_frame,
                        seg.end_frame,
                        diff_frames,
                        prev_cfg.clone(),
                        config.clone(),
                    ));
                }
            } else {
                let _previous = seen.insert(
                    seg.key,
                    (edit_idx, edit_name.to_string(), config.clone(), seg_hashes),
                );
            }
        }
        None
    };

    let init_plan = plan_for_config(&base, &config, settings);
    let init_hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
    assert!(
        check_state(
            &config,
            &init_plan,
            &init_hashes,
            &mut seen,
            &mut total_segments_checked,
            &mut equal_key_verifications,
            0,
            "initial",
        )
        .is_none()
    );

    let mut prev_config = config.clone();
    let mut non_revert_idx = 0usize;
    for edit_idx in 1..=edits {
        if edit_idx % 9 == 0 {
            config = prev_config.clone();
            let plan = plan_for_config(&base, &config, settings);
            let hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
            if let Some(m) = check_state(
                &config,
                &plan,
                &hashes,
                &mut seen,
                &mut total_segments_checked,
                &mut equal_key_verifications,
                edit_idx,
                "revert",
            ) {
                panic!(
                    "SOUNDNESS MISMATCH ({label}) at edit {} ({}) vs edit {} ({}): seg {} [{}..{}) diff_frames={:?}",
                    m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7
                );
            }
            continue;
        }
        prev_config = config.clone();
        let category = if non_revert_idx < 32 {
            (non_revert_idx * 7) % 32
        } else {
            rng.range_usize(32)
        };
        non_revert_idx += 1;
        let edit_name = apply_random_edit(&mut config, &project, &mut rng, category);
        let plan = plan_for_config(&base, &config, settings);
        let hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
        if let Some(m) = check_state(
            &config,
            &plan,
            &hashes,
            &mut seen,
            &mut total_segments_checked,
            &mut equal_key_verifications,
            edit_idx,
            edit_name,
        ) {
            panic!(
                "SOUNDNESS MISMATCH ({label}) at edit {} ({}) vs edit {} ({}): seg {} [{}..{}) diff_frames={:?}\nprev_cfg={:?}\ncurr_cfg={:?}",
                m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7, m.8, m.9
            );
        }
    }

    eprintln!(
        "FUZZ RESULT ({label} {}x{}): edits={edits}, segments_checked={total_segments_checked}, equal_key_verifications={equal_key_verifications}, unique_keys={}, mismatches=0",
        resolution_base.x,
        resolution_base.y,
        seen.len()
    );
    assert!(
        equal_key_verifications > 0,
        "fuzz test must exercise equal-key verifications"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn soundness_fuzz_720p_equal_key_implies_bit_identical_nv12() {
    let edits: usize = std::env::var("CAP_CACHE_FUZZ_720P_EDITS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);
    run_soundness_fuzz(XY::new(1280, 720), edits, 0x0072_0BAD_F00D_1234, "720p").await;
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn middle_start_missing_run_matches_full_render_bit_for_bit() {
    let count: usize = std::env::var("CAP_CACHE_MIDDLE_START_CONFIGS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 3, 10);
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(320, 240),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base_cfg = base_two_clip_config(3.0);
    let base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(base_cfg.clone())
            .with_force_ffmpeg_decoder(true)
            .with_output_path(dir.path().join("out.mp4"))
            .build(),
    )
    .await
    .unwrap();

    let mut rng = XorShift64::new(0x004D_1DD1_E57A_7001);
    let mut total_frames_verified = 0usize;

    for idx in 0..count {
        let mut config = base_two_clip_config(3.0);
        let label: String = match idx {
            0 => {
                config.screen_motion_blur = 0.85;
                config.cursor.motion_blur = 0.85;
                config.timeline.as_mut().unwrap().zoom_segments = vec![make_zoom_segment(
                    1.4,
                    3.8,
                    2.2,
                    ZoomMode::Manual { x: 0.65, y: 0.35 },
                )];
                "motion_blur_and_zoom".to_string()
            }
            1 => {
                config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Heavy;
                config.camera.hide = false;
                "camera_blur_heavy".to_string()
            }
            2 => {
                config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Remove;
                config.camera.hide = false;
                "camera_blur_remove".to_string()
            }
            3 => {
                config.background.source = BackgroundSource::Gradient {
                    from: [20, 40, 220],
                    to: [240, 80, 140],
                    angle: 60,
                    noise_intensity: Some(35.0),
                    noise_scale: Some(2.0),
                    animated: Some(true),
                    animation_speed: Some(1.5),
                };
                "animated_gradient_noise".to_string()
            }
            4 => {
                config.captions = Some(cap_project::CaptionsData {
                    segments: Vec::new(),
                    settings: CaptionSettings {
                        enabled: true,
                        active_word_highlight: true,
                        fade_duration: 0.25,
                        ..CaptionSettings::default()
                    },
                    source_timed: false,
                });
                config.timeline.as_mut().unwrap().caption_segments = vec![CaptionTrackSegment {
                    id: "cap-mid".to_string(),
                    start: 1.5,
                    end: 4.2,
                    text: "Middle start caption parity check".to_string(),
                    words: vec![
                        CaptionWord {
                            text: "Middle".to_string(),
                            start: 1.5,
                            end: 2.2,
                        },
                        CaptionWord {
                            text: "start".to_string(),
                            start: 2.2,
                            end: 2.9,
                        },
                        CaptionWord {
                            text: "caption".to_string(),
                            start: 2.9,
                            end: 3.5,
                        },
                        CaptionWord {
                            text: "parity".to_string(),
                            start: 3.5,
                            end: 4.2,
                        },
                    ],
                    fade_duration_override: None,
                    linger_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                }];
                "captions_word_highlight".to_string()
            }
            5 => {
                config.keyboard = Some(KeyboardData {
                    settings: KeyboardSettings {
                        enabled: true,
                        fade_duration: 0.2,
                        ..KeyboardSettings::default()
                    },
                });
                config.timeline.as_mut().unwrap().keyboard_segments = vec![
                    KeyboardTrackSegment {
                        id: "kb-1".to_string(),
                        start: 1.6,
                        end: 2.4,
                        display_text: "⌘C".to_string(),
                        keys: vec![KeyPressDisplay {
                            key: "C".to_string(),
                            time_offset: 0.0,
                        }],
                        fade_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    },
                    KeyboardTrackSegment {
                        id: "kb-2".to_string(),
                        start: 2.35,
                        end: 3.4,
                        display_text: "⌘V".to_string(),
                        keys: vec![KeyPressDisplay {
                            key: "V".to_string(),
                            time_offset: 0.0,
                        }],
                        fade_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    },
                ];
                "keyboard_handoff".to_string()
            }
            6 => {
                config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                    segment_index: 1,
                    kind: ClipTransitionType::PushLeft,
                    duration: 0.8,
                }];
                "clip_transition_push".to_string()
            }
            7 => {
                config.screen_motion_blur = 0.7;
                config.cursor.motion_blur = 0.7;
                config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Light;
                config.background.source = BackgroundSource::Gradient {
                    from: [15, 180, 120],
                    to: [120, 40, 220],
                    angle: 135,
                    noise_intensity: Some(20.0),
                    noise_scale: Some(1.5),
                    animated: Some(true),
                    animation_speed: Some(1.0),
                };
                config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                    segment_index: 1,
                    kind: ClipTransitionType::CrossFade,
                    duration: 0.6,
                }];
                config.timeline.as_mut().unwrap().zoom_segments =
                    vec![make_zoom_segment(1.5, 3.5, 1.8, ZoomMode::Auto)];
                "combined_all_stateful".to_string()
            }
            8 => {
                config.background.source = BackgroundSource::AnimatedGradient {
                    config: cap_project::AnimatedGradientConfig::default(),
                };
                "animated_gradient_shader".to_string()
            }
            _ => {
                let mut names = Vec::new();
                for _ in 0..4 {
                    let cat = rng.range_usize(32);
                    let n = apply_random_edit(&mut config, &project, &mut rng, cat);
                    names.push(n);
                }
                if idx % 3 == 0 {
                    config.screen_motion_blur = 0.6;
                    config.cursor.motion_blur = 0.6;
                }
                if idx % 4 == 0 {
                    config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Light;
                }
                if idx % 5 == 0
                    && config
                        .timeline
                        .as_ref()
                        .is_some_and(|t| t.segments.len() >= 2)
                {
                    config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                        segment_index: 1,
                        kind: match idx % 4 {
                            0 => ClipTransitionType::CrossFade,
                            1 => ClipTransitionType::WipeLeft,
                            2 => ClipTransitionType::Zoom,
                            _ => ClipTransitionType::FadeThroughBlack,
                        },
                        duration: 0.6,
                    }];
                }
                format!("rand_{idx}_{}", names.join("+"))
            }
        };

        let plan = plan_for_config(&base, &config, settings);
        assert!(
            plan.segments.len() >= 2,
            "config {idx} ({label}) produced <2 segments"
        );
        let seg_idx = (plan.segments.len() / 2).max(1);
        let seg = &plan.segments[seg_idx];
        let (window, preroll) =
            missing_run_window_and_preroll(&plan, seg_idx..(seg_idx + 1), settings.fps);

        let full_hashes = Box::pin(render_export_channel_hashes(
            &base, &config, settings, None, 0,
        ))
        .await;
        let middle_hashes = Box::pin(render_export_channel_hashes(
            &base,
            &config,
            settings,
            Some(window),
            preroll,
        ))
        .await;

        let expected_len = seg.frame_count() as usize;
        assert_eq!(
            middle_hashes.len(),
            expected_len,
            "config {idx} ({label}): middle run frame count mismatch"
        );
        let start = seg.start_frame as usize;
        let end = seg.end_frame as usize;
        let diff_frames: Vec<usize> = middle_hashes
            .iter()
            .zip(&full_hashes[start..end])
            .enumerate()
            .filter_map(|(i, (m, f))| (m != f).then_some(start + i))
            .collect();
        assert!(
            diff_frames.is_empty(),
            "MIDDLE-START MISMATCH on config {idx} ({label}), seg {seg_idx} [{start}..{end}), preroll={preroll}, has_camera_blur={}: diff_frames={diff_frames:?}",
            seg.has_camera_blur
        );
        total_frames_verified += expected_len;
    }

    eprintln!(
        "MIDDLE-START RESULT: configs={count}, middle_frames_verified={total_frames_verified}, mismatches=0"
    );
}

fn small_plan(segments: Vec<Range<u32>>) -> ExportCachePlan {
    ExportCachePlan {
        encoder_mode: CacheEncoderMode::Libx264Standard {
            threads: 1,
            bitrate: 80_000,
            max_bitrate: 120_000,
        },
        output_size: (320, 180),
        fps: 30,
        gop: segments.first().map_or(60, |segment| segment.end),
        total_frames: segments.last().map_or(60 * 100, |segment| segment.end),
        segments: segments
            .into_iter()
            .enumerate()
            .map(|(index, frames)| SegmentPlanEntry {
                start_frame: frames.start,
                end_frame: frames.end,
                key: [index as u8; 32],
                has_camera_blur: false,
            })
            .collect(),
        audio_key: [0; 32],
        missing_music: Default::default(),
    }
}

#[test]
fn cache_room_projects_the_size_after_a_minute_of_video() {
    let dir = tempfile::tempdir().unwrap();
    let cache = SegmentCache::open(dir.path().to_path_buf(), 1_000_000).unwrap();
    let plan = small_plan(Vec::new());
    let room = || CacheRoom::new(&cache, &plan, &[], u64::MAX, false);

    let small = room();
    let large = room();
    let prepared = CacheRoom::for_preparation(&cache, &plan, &[]);
    for segment in 1..=100 {
        small.stored(60, 10_000);
        assert!(!small.is_full());
        large.stored(60, 10_100);
        assert_eq!(large.is_full(), segment >= 30);
        prepared.stored(60, 10_100);
        assert_eq!(prepared.is_full(), segment == 100);
    }
    small.stored(60, 1);
    assert!(small.is_full());

    let long = room();
    long.stored(60 * 29, 10);
    assert!(!long.fits());
    long.stored(60, 10);
    assert!(long.fits());
    long.mark_full();
    assert!(!long.fits());

    let short_plan = small_plan(vec![0..60, 60..1_200]);
    let short = CacheRoom::for_preparation(&cache, &short_plan, &[]);
    short.stored(600, 800_000);
    assert!(short.fits());
    short.stored(0, 1);
    assert!(!short.fits());
    short.stored(600, 0);
    assert!(short.fits());
}

#[test]
fn cached_segments_count_together_before_the_size_is_projected() {
    let dir = tempfile::tempdir().unwrap();
    let plan = small_plan((0..60).map(|i| i * 60..(i + 1) * 60).collect());
    let cache = SegmentCache::open(dir.path().to_path_buf(), 1_000_000).unwrap();
    for (index, segment) in plan.segments.iter().enumerate() {
        let bytes = if index < 30 { 20_000 } else { 5_000 };
        std::fs::write(cache.video_path(&segment.key), vec![0; bytes]).unwrap();
    }

    let fits = |cache: &SegmentCache, hits: &[bool], spare_bytes| {
        CacheRoom::new(cache, &plan, hits, spare_bytes, false).fits()
    };
    let mut hits = vec![true; 60];
    assert!(fits(&cache, &hits, u64::MAX));
    assert!(fits(&cache, &hits, 0));
    hits[59] = false;
    assert!(fits(&cache, &hits, u64::MAX));
    assert!(!fits(&cache, &hits, 0));

    let _pin = cache.pin(plan.segments.iter().map(|segment| segment.key));
    let smaller = SegmentCache::open(dir.path().to_path_buf(), 700_000).unwrap();
    assert!(!fits(&smaller, &hits, u64::MAX));
    hits[59] = true;
    assert!(fits(&smaller, &hits, u64::MAX));
}

#[test]
fn an_oversized_preparation_keeps_the_parts_of_other_recordings() {
    let dir = tempfile::tempdir().unwrap();
    let budget = 1_000_000;
    let shared = SegmentCache::open(dir.path().join("cache"), budget).unwrap();
    let own = shared.for_recording(dir.path().join("own.cap"));
    let other = shared.for_recording(dir.path().join("other.cap"));
    let segment = |frame_count: u32, bytes: usize| CachedVideoSegment {
        frame_count,
        extradata: Vec::new(),
        thumbnail_jpeg: Vec::new(),
        packets: (0..i64::from(frame_count))
            .map(|pts| CachedPacket {
                pts,
                dts: pts,
                duration: 1,
                is_key: pts == 0,
                data: vec![1; bytes / frame_count as usize],
            })
            .collect(),
    };
    let prepare = |total_frames, other_bytes, first_minute_bytes, next_bytes| {
        let plan = small_plan(vec![0..1, 1..total_frames]);
        shared.remove_all().unwrap();
        other
            .put_video_segment(&[1; 32], &segment(1, other_bytes))
            .unwrap();
        let _pin = own.pin([[2; 32], [3; 32]]);
        let room = Arc::new(CacheRoom::for_preparation(&own, &plan, &[]));
        let (tx, writer) = spawn_cache_writer(own.clone(), Arc::clone(&room), None, || false);
        tx.send(([2; 32], segment(30, first_minute_bytes))).unwrap();
        tx.send(([3; 32], segment(1, next_bytes))).unwrap();
        drop(tx);
        writer.join().unwrap();
        assert!(own.video_path(&[2; 32]).exists());
        (room.is_full(), other.video_path(&[1; 32]).exists())
    };
    assert_eq!(prepare(600, 900_000, 60_000, 100_000), (true, true));
    assert_eq!(prepare(600, 900_000, 30_000, 100_000), (true, true));
    assert_eq!(prepare(600, 960_000, 30_000, 20_000), (false, false));
    assert_eq!(prepare(31, 15_000, 980_000, 5_000), (false, false));
    assert_eq!(prepare(32, 15_000, 980_000, 5_000), (true, true));
}

#[test]
fn the_output_size_covers_audio_and_the_container() {
    let plan = small_plan(vec![0..60, 60..1_800]);
    let video = 80_000 / 8 * 60;
    let audio = 320_000 / 8 * 60;
    assert_eq!(plan.output_bytes(None), (video + audio) * 11 / 10);
    let silent = CachedAudioTrack {
        params: None,
        packets: Vec::new(),
    };
    let entry = silent.stored_bytes();
    assert_eq!(plan.output_bytes(Some(&silent)), (video + entry) * 11 / 10);
}

#[test]
fn nothing_is_written_without_space_beside_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let cache = SegmentCache::open(dir.path().to_path_buf(), 1_000_000).unwrap();
    let plan = small_plan(vec![0..2, 2..4]);
    let track = CachedAudioTrack {
        params: Some(AacStreamParams {
            codec_name: "aac".to_string(),
            sample_rate: 48_000,
            channels: 2,
            frame_size: 1024,
            initial_padding: 1024,
            bit_rate: 320_000,
            time_base: ffmpeg::Rational(1, 48_000),
            extradata: vec![1; 5],
        }),
        packets: vec![CachedPacket {
            pts: 0,
            dts: 0,
            duration: 1,
            is_key: true,
            data: vec![1; 100],
        }],
    };
    let store_audio = |spare_bytes| {
        let room = CacheRoom::new(&cache, &plan, &[], spare_bytes, false);
        room.store_audio(&cache, &plan.audio_key, &track);
        (room.is_full(), cache.audio_path(&plan.audio_key).exists())
    };
    assert_eq!(store_audio(0), (true, false));
    assert_eq!(store_audio(track.stored_bytes() - 1), (false, false));
    assert_eq!(store_audio(track.stored_bytes()), (false, true));
    let written = fs::metadata(cache.audio_path(&plan.audio_key)).unwrap();
    assert_eq!(written.len(), track.stored_bytes());

    let segment = CachedVideoSegment {
        frame_count: 1,
        extradata: Vec::new(),
        thumbnail_jpeg: Vec::new(),
        packets: track.packets.clone(),
    };
    let store_video = |index: usize, hits: &[bool], spare_bytes| {
        let room = CacheRoom::new(&cache, &plan, hits, spare_bytes, false);
        let room = Arc::new(room);
        let (tx, writer) = spawn_cache_writer(cache.clone(), Arc::clone(&room), None, || false);
        for entry in &plan.segments[..=index] {
            tx.send((entry.key, segment.clone())).unwrap();
        }
        drop(tx);
        writer.join().unwrap();
        let path = cache.video_path(&plan.segments[index].key);
        (room.is_full(), path.exists())
    };
    let bytes = segment.stored_bytes();
    assert_eq!(store_video(0, &[], bytes - 1), (true, false));
    assert_eq!(store_video(0, &[], bytes), (false, true));
    assert_eq!(store_video(1, &[true, false], bytes), (false, true));
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn exports_that_outgrow_the_cache_finish_and_stay_within_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 4, 15);
    let config = base_two_clip_config(4.0);
    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = async |config: &ProjectConfiguration, output: &str| {
        Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join(output))
                .build_for_mp4(Default::default()),
        )
        .await
        .unwrap()
    };
    let frame_count = |path: &Path| {
        let mut input = ffmpeg::format::input(path).unwrap();
        input
            .packets()
            .filter(|(stream, _)| stream.parameters().medium() == ffmpeg::media::Type::Video)
            .count()
    };
    let cache_dir = dir.path().join("cache");
    let used = || {
        fs::read_dir(&cache_dir)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum::<u64>()
    };
    let open = |budget: u64| CachedExportOptions {
        cache: SegmentCache::open(cache_dir.clone(), budget).unwrap(),
        turbo: true,
    };

    let options = open(64 * 1024 * 1024);
    let prepared = settings
        .prepare_segments(base(&config, "unused.mp4").await, options.clone(), |_| true)
        .await
        .unwrap();
    assert_eq!(prepared, PrepareOutcome::Ready);

    let exporter = base(&config, "unused.mp4").await;
    let plan = plan_for_config(&exporter.0, &config, settings);
    let audio = options
        .cache
        .for_recording(&project)
        .audio_path(&plan.audio_key);
    fs::remove_file(&audio).unwrap();
    let no_room_for_audio = settings
        .prepare_segments(base(&config, "unused.mp4").await, open(used()), |_| true)
        .await
        .unwrap();
    assert_eq!(no_room_for_audio, PrepareOutcome::Incomplete);
    assert!(!audio.exists());

    let mut edited = config.clone();
    edited
        .timeline
        .as_mut()
        .unwrap()
        .text_segments
        .push(make_text_segment(2.3, 3.7, "Edited"));
    let exporter = base(&config, "unused.mp4").await;
    let (before, after) = (
        plan_for_config(&exporter.0, &config, settings),
        plan_for_config(&exporter.0, &edited, settings),
    );
    let owned = options.cache.for_recording(&project);
    let changed: Vec<usize> = (0..before.segments.len())
        .filter(|&i| before.segments[i].key != after.segments[i].key)
        .collect();
    assert_eq!(changed, [1]);
    let replaced = fs::metadata(owned.video_path(&before.segments[1].key))
        .unwrap()
        .len();

    let mut filler = owned
        .get_video_segment(&before.segments[0].key, before.segments[0].frame_count())
        .unwrap();
    filler.packets[0].data.resize(4 * 1024 * 1024, 0);
    let other = open(64 * 1024 * 1024)
        .cache
        .for_recording(dir.path().join("other.cap"));
    other.put_video_segment(&[7; 32], &filler).unwrap();

    let budget = used() - replaced;
    let options = open(budget);
    let _other_editor = options
        .cache
        .for_recording(dir.path().join("other.cap"))
        .pin([[7; 32]]);
    let stitched = settings
        .export_prepared_cached(base(&edited, "stitched.mp4").await, options.clone(), |_| {
            true
        })
        .await
        .unwrap();
    assert_eq!(frame_count(&stitched), 120);
    assert!(!owned.video_path(&after.segments[1].key).exists());
    assert!(used() <= budget);

    options.cache.remove_all().unwrap();
    let options = open(replaced * 3 / 2);
    let outcome = settings
        .prepare_segments(base(&config, "unused.mp4").await, options.clone(), |_| true)
        .await
        .unwrap();
    assert_eq!(outcome, PrepareOutcome::Incomplete);
    assert!(used() <= replaced * 3 / 2);
    let direct = settings
        .export_prepared_cached(
            base(&config, "direct.mp4").await,
            CachedExportOptions {
                turbo: false,
                ..options
            },
            |_| true,
        )
        .await
        .unwrap();
    assert_eq!(frame_count(&direct), 120);
    assert!(used() <= replaced * 3 / 2);

    let options = open(64 * 1024 * 1024);
    options.cache.remove_all().unwrap();
    let deleted = CachedExportOptions {
        cache: options.cache.for_recording(&project),
        turbo: true,
    };
    options.cache.remove_recording(&project).unwrap();
    let outcome = settings
        .prepare_segments(base(&config, "unused.mp4").await, deleted, |_| true)
        .await
        .unwrap();
    assert_eq!(outcome, PrepareOutcome::Incomplete);
    assert_eq!(used(), 0);
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn preparing_without_an_output_writes_nothing_to_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 2, 15);
    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let files = || {
        let mut names: Vec<_> = fs::read_dir(&project)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before = files();
    let base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(base_two_clip_config(2.0))
            .with_force_ffmpeg_decoder(true)
            .without_output()
            .build_for_mp4(Default::default()),
    )
    .await
    .unwrap();
    let mut endless = base_two_clip_config(2.0);
    for hours in [7.0, 1e12] {
        endless.timeline.as_mut().unwrap().segments[0].end = hours * 3600.0;
        assert!(try_plan_for_config(&base.0, &endless, settings).is_none());
    }
    let options = CachedExportOptions {
        cache: SegmentCache::open(dir.path().join("cache"), 64 * 1024 * 1024).unwrap(),
        turbo: true,
    };
    let outcome = settings
        .prepare_segments(base, options, |_| true)
        .await
        .unwrap();
    assert_eq!(outcome, PrepareOutcome::Ready);
    assert_eq!(files(), before);
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn plans_made_without_a_gpu_match_the_full_export() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 2, 15);
    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let builder = || {
        ExporterBase::builder(project.clone())
            .with_config(base_two_clip_config(2.0))
            .with_force_ffmpeg_decoder(true)
    };
    let keys = |plan: ExportCachePlan| {
        let mut keys: Vec<CacheKey> = plan.segments.iter().map(|segment| segment.key).collect();
        keys.push(plan.audio_key);
        keys
    };
    let cursor = CursorEvents {
        clicks: Vec::new(),
        moves: [
            (0, "arrow"),
            (149, "hand"),
            (299, "arrow"),
            (448, "hand"),
            (598, "arrow"),
            (747, "hand"),
            (897, "arrow"),
            (1046, "arrow"),
        ]
        .map(|(time_ms, shape)| CursorMoveEvent {
            active_modifiers: Vec::new(),
            cursor_id: shape.into(),
            time_ms: f64::from(time_ms),
            x: 0.5,
            y: 0.5,
        })
        .into(),
    };
    fs::write(
        project.join("content/segments/segment-0/cursor.json"),
        serde_json::to_vec(&cursor).unwrap(),
    )
    .unwrap();
    let meta_path = project.join("recording-meta.json");
    for blank in [false, true] {
        let mut meta: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        meta["cursorShapeVersion"] = cap_project::CURSOR_SHAPE_VERSION.into();
        meta["blank"] = blank.into();
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();

        let prepared = Box::pin(builder().prepare_for_mp4_cached(Default::default()))
            .await
            .unwrap();
        assert_eq!(prepared.studio_meta.hides_display(), blank);
        let fast = try_plan_fast_without_gpu(settings, &prepared, true)
            .unwrap()
            .unwrap();
        let base = Box::pin(builder().build_for_mp4(Default::default()))
            .await
            .unwrap();
        if base.0.render_constants.is_software_adapter {
            return;
        }
        let full = build_plan_from_base(settings, &base.0, true)
            .unwrap()
            .unwrap();
        assert_eq!(keys(fast), keys(full));
    }
}

#[test]
fn only_pictures_in_their_own_place_are_cached() {
    let check = |frame_number, timeline_frame, substituted| {
        let picture = ExportFrame {
            payload: ExportFramePayload::Cpu(SharedNv12Buffer::from_vec(Vec::new())),
            width: 0,
            height: 0,
            y_stride: 0,
            frame_number,
            timeline_frame,
            substituted,
        };
        ensure_cacheable(&picture, 59)
    };
    assert!(check(0, 59, None).is_ok());
    assert!(check(3, 62, None).is_ok());
    assert!(matches!(
        check(0, 60, None),
        Err(CachedExportError::Unsupported)
    ));
    assert!(matches!(
        check(3, 62, Some(FrameSubstitution::DecodeFailed)),
        Err(CachedExportError::Unsupported)
    ));
    assert!(matches!(
        check(3, 62, Some(FrameSubstitution::RenderFailed)),
        Err(CachedExportError::Fallback(_))
    ));
}

#[test]
fn failed_cache_writes_stop_caching_and_never_count_as_ready() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let cache = SegmentCache::open(cache_dir.clone(), 1_000_000).unwrap();
    let plan = small_plan(vec![0..2, 2..4]);
    let room = Arc::new(CacheRoom::for_preparation(&cache, &plan, &[]));
    let committed = Arc::new(AtomicU32::new(0));
    let segment = || CachedVideoSegment {
        frame_count: 2,
        extradata: Vec::new(),
        thumbnail_jpeg: Vec::new(),
        packets: (0..2)
            .map(|pts| CachedPacket {
                pts,
                dts: pts,
                duration: 1,
                is_key: pts == 0,
                data: vec![1; 16],
            })
            .collect(),
    };
    let write = |key: CacheKey, cancelled: bool| {
        let (tx, writer) = spawn_cache_writer(
            cache.clone(),
            Arc::clone(&room),
            Some(Arc::clone(&committed)),
            move || cancelled,
        );
        tx.send((key, segment())).unwrap();
        drop(tx);
        writer.join().unwrap();
        (committed.load(Ordering::Relaxed), room.is_full())
    };

    assert_eq!(write([1; 32], true), (0, false));
    assert!(!cache.video_path(&[1; 32]).exists());
    assert_eq!(write([1; 32], false), (2, false));
    fs::remove_dir_all(&cache_dir).unwrap();
    fs::write(&cache_dir, b"not a directory").unwrap();
    assert_eq!(write([2; 32], false), (2, true));
}

#[tokio::test]
async fn audio_that_cannot_be_loaded_adds_no_track() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = ProjectConfiguration {
        timeline: Some(empty_timeline(Vec::new())),
        ..Default::default()
    };
    project.timeline.as_mut().unwrap().audio_segments = vec![
        serde_json::from_value(serde_json::json!({
            "start": 0.0,
            "end": 2.0,
            "path": "missing-music.mp3"
        }))
        .unwrap(),
    ];
    assert!(!cap_editor::music_track_ranges(&project).is_empty());

    let mut plan = small_plan(Vec::new());
    assert!(!plan.loaded_music_matches_key(&project, &Default::default()));
    let loaded = MusicTracks::from([("missing-music.mp3".to_string(), Default::default())]);
    assert!(plan.loaded_music_matches_key(&project, &loaded));
    plan.missing_music.insert("missing-music.mp3".to_string());
    assert!(plan.loaded_music_matches_key(&project, &Default::default()));
    assert!(!plan.loaded_music_matches_key(&project, &loaded));

    let has_audio = async |sounds| {
        load_export_audio(&[], &project, dir.path(), sounds, &|| false)
            .await
            .unwrap()
            .has_audio
    };
    assert!(!has_audio(false).await);
    assert!(has_audio(true).await);
    assert!(
        load_export_audio(&[], &project, dir.path(), true, &|| true)
            .await
            .is_none()
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn a_recording_without_a_readable_picture_is_never_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 2, 15);
    let display = project.join("content/segments/segment-0/display.mp4");
    let mut bytes = fs::read(&display).unwrap();
    let atom = |name: &[u8]| bytes.windows(4).position(|part| part == name).unwrap();
    let (pictures, index) = (atom(b"mdat") + 4, atom(b"moov") - 4);
    assert!(pictures < index);
    bytes[pictures..index].fill(0);
    fs::write(&display, bytes).unwrap();

    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(base_two_clip_config(2.0))
            .with_force_ffmpeg_decoder(true)
            .without_output()
            .build_for_mp4(Default::default()),
    )
    .await
    .unwrap();
    let options = CachedExportOptions {
        cache: SegmentCache::open(dir.path().join("cache"), 64 * 1024 * 1024).unwrap(),
        turbo: true,
    };
    let outcome = settings.prepare_segments(base, options, |_| true).await;
    assert_eq!(outcome, Ok(PrepareOutcome::Unsupported));
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn a_camera_that_ends_early_is_still_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_two_clip_project(&project, 4, 15);
    let short = dir.path().join("short.cap");
    create_two_clip_project(&short, 1, 15);
    let camera = "content/segments/segment-0/camera.mp4";
    fs::copy(short.join(camera), project.join(camera)).unwrap();

    for force_ffmpeg_decoder in [true, false] {
        let settings = Mp4ExportSettings {
            fps: 15,
            resolution_base: XY::new(320, 180),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder,
            optimize_filesize: false,
        };
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(base_two_clip_config(4.0))
                .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
                .without_output()
                .build_for_mp4(Default::default()),
        )
        .await
        .unwrap();
        let cache = dir.path().join(format!("cache-{force_ffmpeg_decoder}"));
        let options = CachedExportOptions {
            cache: SegmentCache::open(cache, 64 * 1024 * 1024).unwrap(),
            turbo: true,
        };
        let outcome = settings.prepare_segments(base, options, |_| true).await;
        assert_eq!(outcome, Ok(PrepareOutcome::Ready), "{force_ffmpeg_decoder}");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn encoder_support_is_known_before_opening_media() {
    let settings = Mp4ExportSettings {
        fps: 60,
        resolution_base: XY::new(1920, 1080),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    assert!(settings.can_prepare_segments(true));
    for size in [(320, 180), (1080, 1920), (3840, 2160)] {
        assert_eq!(
            settings.can_prepare_segments(false),
            CacheEncoderMode::resolve(settings, size, false, false).is_some()
        );
    }
}

#[test]
fn audio_key_follows_the_sounds_that_play() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("display.mp4"), b"display").unwrap();
    let cursor = |clicks_at: &[f64]| {
        let clicks = clicks_at
            .iter()
            .map(|&time_ms| CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "0".to_string(),
                time_ms,
                down: true,
            })
            .collect();
        let events = CursorEvents {
            clicks,
            moves: Vec::new(),
        };
        fs::write(
            project.join("cursor.json"),
            serde_json::to_vec(&events).unwrap(),
        )
        .unwrap();
    };
    cursor(&[500.0, 3000.0]);
    fs::write(
        project.join("keyboard.json"),
        serde_json::to_vec(&serde_json::json!({
            "presses": [
                { "key": "A", "keyCode": "A", "timeMs": 700.0, "down": true },
                { "key": "A", "keyCode": "A", "timeMs": 780.0, "down": false }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        project.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Input sounds",
            "segments": [{
                "display": { "path": "display.mp4", "fps": 10 },
                "cursor": "cursor.json",
                "keyboard": "keyboard.json"
            }],
            "cursors": {},
            "status": { "status": "Complete" }
        }))
        .unwrap(),
    )
    .unwrap();
    let recording_meta = RecordingMeta::load_for_project(&project).unwrap();
    let studio_meta = recording_meta.studio_meta().unwrap();
    let recordings = ProjectRecordingsMeta {
        segments: vec![SegmentRecordings {
            display: Video {
                duration: 4.0,
                width: 160,
                height: 120,
                fps: 10,
                start_time: 0.0,
            },
            camera: None,
            mic: None,
            system_audio: None,
        }],
    };
    let settings = Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(160, 120),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    };
    let audio_key = |config: &ProjectConfiguration| {
        let (cursor, hover_changes) = (CursorEvents::default(), HoverChanges::new(Vec::new()));
        let clips = [SegmentKeyClipInput {
            cursor: &cursor,
            hover_changes: &hover_changes,
            screen_size: XY::new(160, 120),
            camera_size: None,
        }];
        let inputs = KeyInputs {
            options: RenderOptions::for_video(&recordings.segments).unwrap(),
            is_software_adapter: false,
            force_ffmpeg_decoder: true,
            recording_meta: &recording_meta,
            studio_meta,
            recordings: &recordings,
            project: config,
            clips: &clips,
            audio_timing_repairs: &[],
            audio_levels: None,
            cancelled: None,
        };
        let plan = build_export_cache_plan(settings, &inputs, true)
            .unwrap()
            .unwrap();
        let stop = AtomicBool::new(true);
        let cancelled = KeyInputs {
            cancelled: Some(&stop),
            ..inputs
        };
        assert!(build_export_cache_plan(settings, &cancelled, true).is_err());
        plan.audio_key
    };

    let mut silent = ProjectConfiguration {
        timeline: Some(empty_timeline(vec![TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.0,
            end: 4.0,
            ..Default::default()
        }])),
        keyboard: Some(KeyboardData {
            settings: KeyboardSettings {
                enabled: true,
                key_sounds: false,
                show_typing: true,
                ..KeyboardSettings::default()
            },
        }),
        ..Default::default()
    };
    silent.cursor.click_sounds = false;
    let key_segment = |start: f64, end: f64| -> KeyboardTrackSegment {
        serde_json::from_value(serde_json::json!({
            "id": "kb-0",
            "start": start,
            "end": end,
            "displayText": "A",
            "keys": []
        }))
        .unwrap()
    };
    silent.timeline.as_mut().unwrap().keyboard_segments = vec![key_segment(0.0, 2.0)];
    let hide_cursor = |config: &mut ProjectConfiguration, start: f64, end: f64| {
        let mut cursor = config.cursor.clone();
        cursor.hide = true;
        config.timeline.as_mut().unwrap().style_segments = vec![StyleSegment {
            start,
            end,
            overrides: StyleOverrides {
                cursor: Some(cursor),
                ..Default::default()
            },
            ..Default::default()
        }];
    };

    let silent_key = audio_key(&silent);
    let mut hidden_and_silent = silent.clone();
    hide_cursor(&mut hidden_and_silent, 0.0, 1.0);
    assert_eq!(audio_key(&hidden_and_silent), silent_key);

    let mut clicking = silent.clone();
    clicking.cursor.click_sounds = true;
    let clicking_key = audio_key(&clicking);
    assert_ne!(clicking_key, silent_key);
    let mut first_click_hidden = clicking.clone();
    hide_cursor(&mut first_click_hidden, 0.0, 1.0);
    assert_ne!(audio_key(&first_click_hidden), clicking_key);
    let mut no_click_hidden = clicking.clone();
    hide_cursor(&mut no_click_hidden, 1.0, 2.0);
    assert_eq!(audio_key(&no_click_hidden), clicking_key);

    let mut typing = silent.clone();
    typing.keyboard.as_mut().unwrap().settings.key_sounds = true;
    let typing_key = audio_key(&typing);
    assert_ne!(typing_key, silent_key);
    let mut overlay_off = typing.clone();
    overlay_off.keyboard.as_mut().unwrap().settings.enabled = false;
    assert_ne!(audio_key(&overlay_off), typing_key);
    let mut key_trimmed = typing.clone();
    key_trimmed.timeline.as_mut().unwrap().keyboard_segments = vec![key_segment(1.0, 2.0)];
    assert_ne!(audio_key(&key_trimmed), typing_key);

    cursor(&[900.0]);
    assert_eq!(audio_key(&silent), silent_key);
    assert_ne!(audio_key(&clicking), clicking_key);
}

#[test]
fn the_thumbnail_does_not_bring_back_a_deleted_recording() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    let thumbnail = project.join("screenshots/display.jpg");
    super::mux::write_thumbnail_bytes(&project, b"first");
    assert!(!project.exists());

    fs::create_dir(&project).unwrap();
    for jpeg in [b"first", b"again"] {
        super::mux::write_thumbnail_bytes(&project, jpeg);
        assert_eq!(fs::read(&thumbnail).unwrap(), jpeg);
    }
}
