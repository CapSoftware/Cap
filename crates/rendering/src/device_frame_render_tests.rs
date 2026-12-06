use super::*;
use cap_project::{
    AspectRatio, BackgroundSource, DEVICE_SPECS, DeviceCutout, DeviceFrameConfiguration,
    DeviceSpec, FrameConfiguration,
};

const OUTPUT: XY<u32> = XY { x: 1920, y: 1080 };
const BACKGROUND: [u8; 3] = [236, 233, 226];

async fn constants(screen: XY<u32>) -> RenderVideoConstants {
    let instance = create_wgpu_instance_sync();
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions::default())
        .await
        .expect("graphics adapter");
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
        .expect("graphics device");
    let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "device-frame-test",
        "display": { "path": "display.mp4", "fps": 60 },
        "camera": null, "audio": null, "cursor": null
    }))
    .expect("metadata");
    RenderVideoConstants {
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
        camera_picture: Default::default(),
        audio_levels: Default::default(),
        background_textures: Arc::new(BackgroundTextureCache::default()),
        is_software_adapter: false,
    }
}

/// A stand-in phone screen: a soft gradient with a few cards, so the frame's
/// fit around real-looking content can be judged by eye.
fn phone_screen(w: u32, h: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let fy = y as f32 / h as f32;
            let fx = x as f32 / w as f32;
            let mut c = [
                (38.0 + 120.0 * fy) as u8,
                (86.0 - 30.0 * fy + 20.0 * fx) as u8,
                (200.0 + 20.0 * fx) as u8,
            ];
            let card = |top: f32, bottom: f32| fy > top && fy < bottom && fx > 0.06 && fx < 0.94;
            if card(0.16, 0.36) || card(0.40, 0.52) || card(0.56, 0.68) {
                c = [248, 248, 250];
            }
            if fy > 0.9 && fx > 0.3 && fx < 0.7 {
                c = [255, 214, 90];
            }
            data.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    data
}

fn project_for(spec: &DeviceSpec) -> ProjectConfiguration {
    let mut project = ProjectConfiguration {
        aspect_ratio: Some(AspectRatio::Wide),
        ..Default::default()
    };
    project.background.source = BackgroundSource::Color {
        value: BACKGROUND.map(u16::from),
        alpha: 255,
    };
    project.background.padding = 12.0;
    project.background.rounding = 0.0;
    project.background.shadow = 60.0;
    project.background.frame = Some(FrameConfiguration {
        style: FrameStyle::Device,
        device: DeviceFrameConfiguration {
            model: spec.id.to_string(),
            finish: spec.finishes[0].id.to_string(),
        },
        ..Default::default()
    });
    project
}

struct Rendered {
    frame: RenderedFrame,
    uniforms: ProjectUniforms,
}

async fn render(spec: &DeviceSpec, landscape: bool) -> Rendered {
    let (w, h) = (spec.native_px.0 / 2, spec.native_px.1 / 2);
    let screen = if landscape {
        XY::new(h, w)
    } else {
        XY::new(w, h)
    };
    let constants = constants(screen).await;
    let project = Arc::new(project_for(spec));
    let frames = DecodedSegmentFrames {
        screen_size: screen,
        screen_frame: Some(DecodedFrame::new(
            phone_screen(screen.x, screen.y),
            screen.x,
            screen.y,
        )),
        camera_frame: None,
        segment_time: 1.0,
        recording_time: 1.0,
        segment_has_camera: false,
        display_placeholder: false,
    };
    let cursor = CursorEvents::default();
    let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 10.0, screen);
    let uniforms = ProjectUniforms::new(
        &constants, &project, 60, 60, OUTPUT, &cursor, &frames, 10.0, &zoom,
    );
    let mut layers = RendererLayers::new(&constants.device, &constants.queue);
    let mut renderer = FrameRenderer::new(&constants);
    let frame = renderer
        .render_immediate(frames, uniforms.clone(), &cursor, true, &mut layers)
        .await
        .expect("device frame render");
    Rendered { frame, uniforms }
}

fn pixel(frame: &RenderedFrame, x: f32, y: f32) -> [u8; 4] {
    let x = x.round().clamp(0.0, frame.width as f32 - 1.0) as u32;
    let y = y.round().clamp(0.0, frame.height as f32 - 1.0) as u32;
    let offset = (y * frame.padded_bytes_per_row + x * 4) as usize;
    <[u8; 4]>::try_from(&frame.data[offset..offset + 4]).expect("pixel")
}

fn dump(frame: &RenderedFrame, name: &str) {
    let Ok(dir) = std::env::var("CAP_DEVICE_FRAME_DUMP") else {
        return;
    };
    let mut rgba = Vec::with_capacity((frame.width * frame.height * 4) as usize);
    for y in 0..frame.height {
        let start = (y * frame.padded_bytes_per_row) as usize;
        rgba.extend_from_slice(&frame.data[start..start + (frame.width * 4) as usize]);
    }
    std::fs::create_dir_all(&dir).expect("dump dir");
    image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .expect("image")
        .save(std::path::Path::new(&dir).join(format!("{name}.png")))
        .expect("save png");
}

fn dark(c: [u8; 4], limit: u8) -> bool {
    c[0] <= limit && c[1] <= limit && c[2] <= limit
}

fn near(c: [u8; 4], expected: [u8; 3], tolerance: u8) -> bool {
    (0..3).all(|i| c[i].abs_diff(expected[i]) <= tolerance)
}

async fn check(spec: &DeviceSpec, landscape: bool) {
    let rendered = render(spec, landscape).await;
    let frame = &rendered.frame;
    dump(
        frame,
        &format!("{}{}", spec.id, if landscape { "-landscape" } else { "" }),
    );

    let [x0, y0, x1, y1] = rendered.uniforms.display.target_bounds;
    let (cw, ch) = (x1 - x0, y1 - y0);
    assert!(cw > 50.0 && ch > 50.0, "{}: content {cw}x{ch}", spec.id);
    assert_eq!(cw > ch, landscape, "{}: orientation", spec.id);

    let mid = pixel(frame, x0 + cw * 0.5, y0 + ch * 0.25);
    assert!(
        near(mid, [248, 248, 250], 12),
        "{}: screen centre {mid:?}",
        spec.id
    );

    let chrome = rendered
        .uniforms
        .frame_chrome
        .as_ref()
        .and_then(|chrome| chrome.device.as_ref())
        .expect("device chrome");
    let body = chrome
        .parts
        .iter()
        .find(|part| part.part == device_frame::DevicePart::Body)
        .expect("body part")
        .composite
        .target_bounds;

    let scale = if landscape {
        ch / spec.screen.0 as f32
    } else {
        ch / spec.screen.1 as f32
    };
    let bezel_mid = spec.bezel as f32 * scale * 0.5;
    let bezel = if landscape {
        pixel(frame, x1 + bezel_mid, y0 + ch * 0.5)
    } else {
        pixel(frame, x0 + cw * 0.5, y1 + bezel_mid)
    };
    assert!(dark(bezel, 24), "{}: bezel {bezel:?}", spec.id);

    let (band_x, band_y) = if landscape {
        (x0 + cw * 0.5, (body[1] + y0) * 0.5)
    } else {
        ((body[0] + x0) * 0.5, y0 + ch * 0.93)
    };
    let between = pixel(frame, band_x, band_y);
    assert!(
        !near(between, BACKGROUND, 6),
        "{}: frame missing between screen and body edge {between:?}",
        spec.id
    );

    let outside = if landscape {
        pixel(frame, x0 + cw * 0.5, body[3] + 40.0)
    } else {
        pixel(frame, body[0] - 60.0, y0 + ch * 0.95)
    };
    assert!(
        (i32::from(BACKGROUND[0]) - i32::from(outside[0])).abs() < 60,
        "{}: outside the body {outside:?}",
        spec.id
    );

    if let DeviceCutout::DynamicIsland { height, top, .. } = spec.cutout {
        let depth = (top + height * 0.5) as f32 * scale;
        let island = if landscape {
            pixel(
                frame,
                x0 + depth,
                y0 + ch * 0.5 - height as f32 * scale * 0.2,
            )
        } else {
            pixel(
                frame,
                x0 + cw * 0.5 - height as f32 * scale * 0.2,
                y0 + depth,
            )
        };
        assert!(dark(island, 30), "{}: island {island:?}", spec.id);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn device_frames_render_around_the_recording() {
    for id in [
        "iphone-17-pro",
        "iphone-16",
        "iphone-14",
        "iphone-se",
        "ipad-pro-11-m4",
        "pixel-9-pro",
        "galaxy-s25-ultra",
        "android-phone",
    ] {
        let spec = cap_project::device_spec(id).expect("spec");
        check(spec, false).await;
    }
    check(cap_project::device_spec("iphone-16-pro").unwrap(), true).await;
    check(cap_project::device_spec("pixel-9-pro").unwrap(), true).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "renders every catalog device; run with CAP_DEVICE_FRAME_DUMP=<dir> to review the art"]
async fn every_device_frame_renders() {
    for spec in DEVICE_SPECS {
        check(spec, false).await;
        check(spec, true).await;
    }
}
