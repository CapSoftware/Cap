use super::*;
use cap_project::{
    AutoRedactConfiguration, BackgroundSource, RedactCategory, RedactStyle,
    redaction::{FaceShape, REDACTIONS_VERSION, RedactionKey, RedactionRegion, Redactions},
};

struct Fixture {
    constants: RenderVideoConstants,
    screen: XY<u32>,
}

async fn fixture(screen: XY<u32>) -> Fixture {
    let instance = create_wgpu_instance_sync();
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: force_software_wgpu_adapter(),
            ..Default::default()
        })
        .await
        .expect("graphics adapter");
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
        .expect("graphics device");
    let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "redact-test",
        "display": { "path": "display.mp4", "fps": 60 },
        "camera": null, "audio": null, "cursor": null
    }))
    .expect("metadata");
    Fixture {
        constants: RenderVideoConstants {
            adapter_name: adapter.get_info().name,
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options: RenderOptions {
                screen_size: screen,
                camera_size: None,
                preserve_screen_alpha: false,
            },
            meta: recording_meta
                .studio_meta()
                .expect("studio metadata")
                .clone(),
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            background_textures: Arc::new(BackgroundTextureCache::default()),
            is_software_adapter: false,
            audio_levels: Default::default(),
            camera_picture: Default::default(),
            redactions: Default::default(),
        },
        screen,
    }
}

fn project(redact: AutoRedactConfiguration) -> Arc<ProjectConfiguration> {
    let mut project = ProjectConfiguration::default();
    project.background.source = BackgroundSource::Color {
        value: [0, 0, 0],
        alpha: 255,
    };
    project.background.padding = 0.0;
    project.background.rounding = 0.0;
    project.background.shadow = 0.0;
    project.timeline = Some(
        serde_json::from_value(serde_json::json!({ "segments": [], "zoomSegments": [] }))
            .expect("timeline"),
    );
    project.auto_redact = redact;
    Arc::new(project)
}

fn region(id: &str, x: f32, y: f32, w: f32, h: f32) -> RedactionRegion {
    RedactionRegion {
        id: id.into(),
        segment: 0,
        category: RedactCategory::Email,
        start: 0.0,
        end: 5.0,
        keys: vec![RedactionKey { t: 0.0, x, y, w, h }],
        shape: None,
    }
}

fn pattern(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let v = ((x * 37 + y * 11) % 200 + 30) as u8;
            let ink = if (x / 3 + y / 5) % 2 == 0 { 20 } else { v };
            data.extend_from_slice(&[ink, v, 255 - v, 255]);
        }
    }
    data
}

async fn render(
    fixture: &Fixture,
    layers: &mut RendererLayers,
    project: &Arc<ProjectConfiguration>,
    frame: &DecodedFrame,
    time: f32,
) -> Vec<u8> {
    let cursor = CursorEvents::default();
    let zoom = ZoomTransformTimeline::from_project(project, &cursor, 10.0, fixture.screen);
    let frames = DecodedSegmentFrames {
        screen_size: fixture.screen,
        screen_frame: Some(frame.clone()),
        camera_frame: None,
        segment_time: time,
        recording_time: time,
        segment_has_camera: false,
        display_placeholder: false,
    };
    let uniforms = ProjectUniforms::new(
        &fixture.constants,
        project,
        60,
        60,
        fixture.screen,
        &cursor,
        &frames,
        10.0,
        &zoom,
    )
    .with_quality(RenderQuality::Export)
    .with_redaction(&fixture.constants, 0, time);
    let mut renderer = FrameRenderer::new(&fixture.constants);
    let rendered = renderer
        .render_immediate(frames, uniforms, &cursor, true, layers)
        .await
        .expect("frame");
    let mut out = Vec::with_capacity((rendered.width * rendered.height * 4) as usize);
    for y in 0..rendered.height {
        let start = (y * rendered.padded_bytes_per_row) as usize;
        out.extend_from_slice(&rendered.data[start..start + (rendered.width * 4) as usize]);
    }
    out
}

fn on(style: RedactStyle) -> AutoRedactConfiguration {
    AutoRedactConfiguration {
        enabled: true,
        style,
        ..Default::default()
    }
}

fn redactions(regions: Vec<RedactionRegion>) -> Arc<Redactions> {
    Arc::new(Redactions {
        version: REDACTIONS_VERSION,
        model: "test".into(),
        scanner: 0,
        mode: Default::default(),
        segments: Vec::new(),
        regions,
    })
}

fn px(data: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [data[i], data[i + 1], data[i + 2], data[i + 3]]
}

#[tokio::test]
async fn off_renders_the_same_bytes_with_or_without_detections() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let frame = DecodedFrame::new(pattern(size.x, size.y), size.x, size.y);
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let off = project(AutoRedactConfiguration::default());
    let before = render(&fixture, &mut layers, &off, &frame, 1.0).await;
    fixture
        .constants
        .redactions
        .set(Some(redactions(vec![region("a", 0.1, 0.1, 0.4, 0.2)])));
    let mut fresh = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let after = render(&fixture, &mut fresh, &off, &frame, 1.0).await;
    assert!(before == after, "a disabled redaction changed the frame");
}

#[tokio::test]
async fn pixelation_covers_the_region_and_nothing_else() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let frame = DecodedFrame::new(pattern(size.x, size.y), size.x, size.y);
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let plain = render(
        &fixture,
        &mut layers,
        &project(AutoRedactConfiguration::default()),
        &frame,
        1.0,
    )
    .await;
    fixture
        .constants
        .redactions
        .set(Some(redactions(vec![region("a", 0.25, 0.25, 0.5, 0.2)])));
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let hidden = render(
        &fixture,
        &mut layers,
        &project(on(RedactStyle::Pixelate)),
        &frame,
        1.0,
    )
    .await;
    let (x0, y0, x1, y1) = (79, 41, 241, 85);
    let block = crate::redaction::block_size((y1 - y0) as f32, 0.5, RedactStyle::Pixelate);
    let mut changed_outside = 0;
    let mut changed_inside = 0;
    for y in 0..size.y {
        for x in 0..size.x {
            let inside = x >= x0 && x < x1 && y >= y0 && y < y1;
            let differs = px(&plain, size.x, x, y) != px(&hidden, size.x, x, y);
            if inside {
                changed_inside += usize::from(differs);
            } else {
                changed_outside += usize::from(differs);
            }
        }
    }
    assert_eq!(changed_outside, 0, "pixels outside the region changed");
    assert!(
        changed_inside > ((x1 - x0) * (y1 - y0)) as usize * 8 / 10,
        "only {changed_inside} pixels inside changed"
    );
    let mut distinct = std::collections::HashSet::new();
    for y in (y0..y1).step_by(block as usize) {
        for x in (x0..x1).step_by(block as usize) {
            let a = px(&hidden, size.x, x, y);
            for dy in 0..block.min(y1 - y) {
                for dx in 0..block.min(x1 - x) {
                    assert_eq!(
                        px(&hidden, size.x, x + dx, y + dy),
                        a,
                        "block at {x},{y} is not flat"
                    );
                }
            }
            distinct.insert(a);
        }
    }
    assert!(distinct.len() > 1, "every block came out the same");
}

#[tokio::test]
async fn blocks_cut_short_by_the_region_edge_hide_the_stripes_under_them() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let mut data = Vec::with_capacity((size.x * size.y * 4) as usize);
    for _ in 0..size.y {
        for x in 0..size.x {
            let v = if x % 4 < 2 { 255 } else { 0 };
            data.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let frame = DecodedFrame::new(data, size.x, size.y);
    let regions = (0..5)
        .map(|i| {
            region(
                &format!("r{i}"),
                0.1,
                0.1 + i as f32 * 0.15,
                (100 + i) as f32 / size.x as f32,
                0.04,
            )
        })
        .collect();
    fixture.constants.redactions.set(Some(redactions(regions)));
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let hidden = render(
        &fixture,
        &mut layers,
        &project(on(RedactStyle::Pixelate)),
        &frame,
        1.0,
    )
    .await;
    for i in 0..5u32 {
        let y = ((0.12 + i as f32 * 0.15) * size.y as f32) as u32;
        for x in 31..=132 + i {
            let [r, ..] = px(&hidden, size.x, x, y);
            assert!(
                (40..=215).contains(&r),
                "region {i} shows a stripe at {x},{y} ({r})"
            );
        }
    }
}

#[tokio::test]
async fn a_reused_frame_follows_changed_regions() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let frame = DecodedFrame::new(pattern(size.x, size.y), size.x, size.y);
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let plain = render(
        &fixture,
        &mut layers,
        &project(AutoRedactConfiguration::default()),
        &frame,
        1.0,
    )
    .await;
    fixture.constants.redactions.set(Some(redactions(vec![
        region("a", 0.05, 0.05, 0.3, 0.15),
        region("b", 0.5, 0.6, 0.3, 0.15),
    ])));
    let enabled = project(on(RedactStyle::Pixelate));
    let both = render(&fixture, &mut layers, &enabled, &frame, 1.0).await;
    assert_ne!(px(&both, size.x, 40, 15), px(&plain, size.x, 40, 15));
    let mut keep_a = on(RedactStyle::Pixelate);
    keep_a.excluded.push("a".into());
    let only_b = render(&fixture, &mut layers, &project(keep_a), &frame, 1.0).await;
    for y in 9..36 {
        for x in 16..112 {
            assert_eq!(
                px(&only_b, size.x, x, y),
                px(&plain, size.x, x, y),
                "region a stayed hidden at {x},{y} after it was kept"
            );
        }
    }
    assert_ne!(px(&only_b, size.x, 200, 120), px(&plain, size.x, 200, 120));
    let off = render(
        &fixture,
        &mut layers,
        &project(AutoRedactConfiguration::default()),
        &frame,
        1.0,
    )
    .await;
    assert!(
        off == plain,
        "turning auto redact off left marks on a reused frame"
    );
}

#[tokio::test]
async fn every_region_is_hidden_on_a_crowded_frame() {
    let size = XY::new(640, 360);
    let fixture = fixture(size).await;
    let frame = DecodedFrame::new(pattern(size.x, size.y), size.x, size.y);
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let plain = render(
        &fixture,
        &mut layers,
        &project(AutoRedactConfiguration::default()),
        &frame,
        1.0,
    )
    .await;
    let (columns, rows) = (30u32, 40u32);
    let mut regions = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            regions.push(region(
                &format!("r{row}-{column}"),
                column as f32 / columns as f32 + 0.004,
                row as f32 / rows as f32 + 0.004,
                0.024,
                0.016,
            ));
        }
    }
    let boxes: Vec<(u32, u32, u32, u32)> = regions
        .iter()
        .map(|region| {
            let key = &region.keys[0];
            let x0 = (key.x * size.x as f32).ceil() as u32;
            let y0 = (key.y * size.y as f32).ceil() as u32;
            let x1 = ((key.x + key.w) * size.x as f32).floor() as u32;
            let y1 = ((key.y + key.h) * size.y as f32).floor() as u32;
            (x0, y0, x1, y1)
        })
        .collect();
    fixture.constants.redactions.set(Some(redactions(regions)));
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let hidden = render(
        &fixture,
        &mut layers,
        &project(on(RedactStyle::Pixelate)),
        &frame,
        1.0,
    )
    .await;
    for (index, &(x0, y0, x1, y1)) in boxes.iter().enumerate() {
        let mut changed = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                changed += usize::from(px(&plain, size.x, x, y) != px(&hidden, size.x, x, y));
            }
        }
        let area = ((x1 - x0) * (y1 - y0)) as usize;
        assert!(
            changed * 10 > area * 6,
            "region {index} of {} was not hidden ({changed} of {area} pixels changed)",
            boxes.len()
        );
    }
}

#[tokio::test]
async fn blur_hides_the_region_too() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let frame = DecodedFrame::new(pattern(size.x, size.y), size.x, size.y);
    fixture
        .constants
        .redactions
        .set(Some(redactions(vec![region("a", 0.25, 0.25, 0.5, 0.2)])));
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    let blurred = render(
        &fixture,
        &mut layers,
        &project(on(RedactStyle::Blur)),
        &frame,
        1.0,
    )
    .await;
    let source = pattern(size.x, size.y);
    let mut original_contrast = 0u64;
    let mut blurred_contrast = 0u64;
    for y in 46..80 {
        for x in 81..239 {
            let a = u64::from(px(&source, size.x, x, y)[0]);
            let b = u64::from(px(&source, size.x, x - 1, y)[0]);
            original_contrast += a.abs_diff(b);
            let a = u64::from(px(&blurred, size.x, x, y)[0]);
            let b = u64::from(px(&blurred, size.x, x - 1, y)[0]);
            blurred_contrast += a.abs_diff(b);
        }
    }
    assert!(
        blurred_contrast * 10 < original_contrast,
        "blur kept too much detail: {blurred_contrast} vs {original_contrast}"
    );
}

const PAGE: [u8; 3] = [230, 20, 20];

/// A page of one colour with a round picture at each place, in shades of a
/// colour of its own.
fn pictures(size: XY<u32>, places: &[(f32, f32, f32, usize)]) -> Vec<u8> {
    let mut data = Vec::with_capacity((size.x * size.y * 4) as usize);
    for y in 0..size.y {
        for x in 0..size.x {
            let depth = |(cx, cy, r, _): &(f32, f32, f32, usize)| {
                r - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)
            };
            let on = places
                .iter()
                .max_by(|a, b| depth(a).total_cmp(&depth(b)))
                .filter(|place| depth(place) >= 0.);
            let mut colour = PAGE;
            if let Some((.., channel)) = on {
                colour = [0; 3];
                colour[*channel] = if (x / 3 + y / 3) % 2 == 0 { 250 } else { 90 };
            }
            data.extend_from_slice(&[colour[0], colour[1], colour[2], 255]);
        }
    }
    data
}

fn face(id: &str, size: XY<u32>, (cx, cy, r, _): (f32, f32, f32, usize)) -> RedactionRegion {
    let (w, h) = (size.x as f32, size.y as f32);
    RedactionRegion {
        category: RedactCategory::Face,
        shape: Some(FaceShape {
            radius: Some(0.5),
            face: 0.5,
            within: Vec::new(),
        }),
        ..region(id, (cx - r) / w, (cy - r) / h, 2. * r / w, 2. * r / h)
    }
}

fn faces_on(style: RedactStyle) -> AutoRedactConfiguration {
    let mut config = AutoRedactConfiguration {
        face_style: style,
        ..on(RedactStyle::Pixelate)
    };
    config.categories.push(RedactCategory::Face);
    config
}

async fn show(
    fixture: &Fixture,
    data: Vec<u8>,
    config: AutoRedactConfiguration,
    regions: Vec<RedactionRegion>,
) -> Vec<u8> {
    fixture.constants.redactions.set(Some(redactions(regions)));
    let frame = DecodedFrame::new(data, fixture.screen.x, fixture.screen.y);
    let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
    render(fixture, &mut layers, &project(config), &frame, 1.0).await
}

#[tokio::test]
async fn a_picture_is_hidden_in_its_own_colours_and_nothing_beside_it_changes() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let places = [
        (60., 90., 24., 1),
        (108., 90., 24., 2),
        (220., 60., 40., 1),
        (250., 110., 40., 2),
    ];
    let source = pictures(size, &places);
    let off = AutoRedactConfiguration::default();
    let plain = show(&fixture, source.clone(), off, Vec::new()).await;
    for style in [RedactStyle::Blur, RedactStyle::Pixelate] {
        let regions = places
            .iter()
            .enumerate()
            .map(|(i, place)| face(&format!("f{i}"), size, *place))
            .collect();
        let hidden = show(&fixture, source.clone(), faces_on(style), regions).await;
        for y in 0..size.y {
            for x in 0..size.x {
                let depth = |i: usize| {
                    let (cx, cy, r, _) = places[i];
                    r - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)
                };
                let (before, after) = (px(&plain, size.x, x, y), px(&hidden, size.x, x, y));
                let deepest = (0..4)
                    .max_by(|a, b| depth(*a).total_cmp(&depth(*b)))
                    .unwrap();
                if depth(deepest) < -1. {
                    assert_eq!(before, after, "{style:?} changed the page at {x},{y}");
                } else if depth(deepest) >= 0. && depth(1 - deepest % 2 + deepest / 2 * 2) < -1. {
                    let channel = places[deepest].3;
                    assert!(
                        (130..=210).contains(&after[channel]),
                        "{style:?} left detail at {x},{y}: {after:?}"
                    );
                    assert!(
                        after[0] <= 3 && after[3 - channel] <= 3,
                        "{style:?} took colour from outside at {x},{y}: {after:?}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn an_oval_covers_the_whole_face_and_stays_in_its_picture() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let source = pattern(size.x, size.y);
    let off = AutoRedactConfiguration::default();
    let plain = show(&fixture, source.clone(), off, Vec::new()).await;
    let within = RedactionKey {
        t: 0.0,
        x: 100. / 320.,
        y: 0.,
        w: 220. / 320.,
        h: 1.,
    };
    let mut oval = region("a", 90. / 320., 40. / 180., 76. / 320., 108. / 180.);
    oval.category = RedactCategory::Face;
    oval.shape = Some(FaceShape {
        radius: None,
        face: 1. / 1.52,
        within: vec![within],
    });
    let regions = vec![oval];
    let hidden = show(
        &fixture,
        source.clone(),
        faces_on(RedactStyle::Blur),
        regions,
    )
    .await;
    let channel = |x, y| i32::from(px(&hidden, size.x, x, y)[1]);
    for y in 72..130 {
        for x in 105..152 {
            let step = (channel(x, y) - channel(x + 1, y)).abs();
            assert!(step <= 6, "the face shows at {x},{y}");
        }
    }
    for y in 0..size.y {
        for x in (0..100).chain(180..size.x) {
            assert_eq!(px(&plain, size.x, x, y), px(&hidden, size.x, x, y));
        }
    }
}

#[tokio::test]
async fn text_masks_are_the_same_with_and_without_faces() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let place = (100., 90., 40., 1);
    let source = pictures(size, &[place]);
    let text = region("a", 0.1, 0.45, 0.6, 0.12);
    for style in [RedactStyle::Pixelate, RedactStyle::Blur] {
        let without = show(&fixture, source.clone(), on(style), vec![text.clone()]).await;
        for face_style in [RedactStyle::Pixelate, RedactStyle::Blur] {
            let config = AutoRedactConfiguration {
                style,
                ..faces_on(face_style)
            };
            let regions = vec![face("f", size, place), text.clone()];
            let with = show(&fixture, source.clone(), config, regions).await;
            for y in 79..104 {
                for x in 31..225 {
                    assert_eq!(px(&without, size.x, x, y), px(&with, size.x, x, y));
                }
            }
            assert_ne!(px(&without, size.x, 100, 60), px(&with, size.x, 100, 60));
        }
    }
}

#[tokio::test]
async fn a_face_mask_is_where_the_frame_shown_was_recorded() {
    let size = XY::new(320, 180);
    let fixture = fixture(size).await;
    let (first, second) = ((60., 90., 24., 1), (200., 90., 24., 1));
    let mut moving = face("f", size, first);
    let next = face("f", size, second).keys[0];
    moving.keys.push(RedactionKey {
        t: 1.0 - 1e-4,
        ..moving.keys[0]
    });
    moving.keys.push(RedactionKey { t: 1.0, ..next });
    fixture
        .constants
        .redactions
        .set(Some(redactions(vec![moving])));
    let config = project(faces_on(RedactStyle::Blur));
    for (secs, place, other) in [(1.0 - 1. / 60., first, second), (1.0, second, first)] {
        let frame = DecodedFrame::new(pictures(size, &[first, second]), size.x, size.y)
            .with_presentation_secs(secs);
        let mut layers = RendererLayers::new(&fixture.constants.device, &fixture.constants.queue);
        let shown = render(&fixture, &mut layers, &config, &frame, 1.0).await;
        let contrast = |(cx, ..): (f32, f32, f32, usize)| {
            let row = (cx as u32 - 12..cx as u32 + 12).map(|x| px(&shown, size.x, x, 90)[1]);
            row.clone().max().unwrap() - row.min().unwrap()
        };
        assert!(contrast(place) < 30, "the picture shows at {secs}");
        assert!(
            contrast(other) > 100,
            "the mask is in the wrong place at {secs}"
        );
    }
}

/// GPU cost of the pass at 4K with a realistic number of regions. Run with
/// `cargo test -p cap-rendering --release --lib redaction_gpu_cost -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "benchmark"]
async fn redaction_gpu_cost() {
    let size = XY::new(3840, 2160);
    let fixture = fixture(size).await;
    let device = &fixture.constants.device;
    let queue = &fixture.constants.queue;
    let texture = crate::composite_frame::CompositeVideoFramePipeline::create_frame_texture(
        device, size.x, size.y,
    );
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pattern(size.x, size.y),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size.x * 4),
            rows_per_image: Some(size.y),
        },
        wgpu::Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: 1,
        },
    );
    let mut redactor = crate::redaction::Redactor::new(device);
    for count in [1usize, 10, 40, 100, 500, 1000, 2000] {
        // Rows of short boxes, like a dense table or log: 40 a row.
        let frame = crate::redaction::RedactionFrame {
            rects: (0..count)
                .map(|i| crate::redaction::RedactionRect {
                    x: 0.01 + (i % 40) as f32 * 0.0245,
                    y: 0.01 + (i / 40) as f32 * 0.0195,
                    w: 0.02,
                    h: 0.012,
                    highlighted: false,
                })
                .collect(),
            style: RedactStyle::Pixelate,
            amount: 0.5,
            faces: Vec::new(),
            face_style: RedactStyle::Blur,
        };
        let mut samples = Vec::new();
        for round in 0..60 {
            let mut encoder = device.create_command_encoder(&Default::default());
            redactor.encode(device, queue, &mut encoder, &texture, &frame);
            let started = std::time::Instant::now();
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::Wait).expect("poll");
            if round >= 10 {
                samples.push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }
        samples.sort_by(f64::total_cmp);
        eprintln!(
            "4K redaction, {count} regions: p50 {:.3} ms, p95 {:.3} ms (submit + wait)",
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100]
        );
    }
    let mut samples = Vec::new();
    for round in 0..60 {
        let encoder = device.create_command_encoder(&Default::default());
        let started = std::time::Instant::now();
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::Wait).expect("poll");
        if round >= 10 {
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    samples.sort_by(f64::total_cmp);
    eprintln!(
        "empty submit baseline: p50 {:.3} ms, p95 {:.3} ms",
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100]
    );
}
