use super::*;
use crate::{composite_frame::CompositeVideoFramePipeline, yuv_converter::YuvConverterPipelines};
use cap_project::{BackgroundSource, FrameConfiguration, FrameStyle, FrameTheme};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;

/// The shader as a driver that reports every texture's width as 1 runs it.
fn with_width_reported_as_one(shader: &str) -> String {
    let mut parts = shader.split("textureDimensions(");
    let mut forced = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (texture, rest) = part.split_once(')').expect("textureDimensions argument");
        forced += &format!("vec2<u32>(1u, textureDimensions({texture}).y){rest}");
    }
    forced
}

async fn browser_framed_video(width_reported_as_one: bool) -> Vec<u8> {
    let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "reported-texture-size",
        "display": { "path": "display.mp4", "fps": 60 },
        "camera": null, "audio": null, "cursor": null
    }))
    .expect("metadata");
    let meta = recording_meta.studio_meta().expect("studio").clone();
    let options = RenderOptions {
        screen_size: XY::new(WIDTH, HEIGHT),
        camera_size: None,
        preserve_screen_alpha: false,
    };
    let constants = RenderVideoConstants::new_with_options(options, recording_meta, meta)
        .await
        .expect("graphics adapter");

    let mut project = ProjectConfiguration::default();
    project.background.source = BackgroundSource::Color {
        value: [0, 0, 255],
        alpha: 255,
    };
    project.background.padding = 10.0;
    project.background.frame = Some(FrameConfiguration {
        style: FrameStyle::Browser,
        theme: FrameTheme::Light,
        ..Default::default()
    });

    let mut nv12: Vec<u8> = (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |x| 40 + ((x / 8 + y / 8) % 8) as u8 * 24))
        .collect();
    nv12.resize((WIDTH * HEIGHT * 3 / 2) as usize, 128);
    let frames = DecodedSegmentFrames {
        screen_size: options.screen_size,
        screen_frame: Some(DecodedFrame::new_nv12(nv12, WIDTH, HEIGHT, WIDTH, WIDTH)),
        camera_frame: None,
        segment_time: 0.0,
        recording_time: 0.0,
        segment_has_camera: false,
        display_placeholder: false,
    };
    let cursor = CursorEvents::default();
    let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 1.0, options.screen_size);
    let uniforms = ProjectUniforms::new(
        &constants,
        &Arc::new(project),
        0,
        60,
        options.screen_size,
        &cursor,
        &frames,
        1.0,
        &zoom,
    );

    let mut layers = RendererLayers::new(&constants.device, &constants.queue);
    if width_reported_as_one {
        let device = &constants.device;
        let converter = Arc::new(YuvConverterPipelines::with_nv12_shader(
            device,
            &with_width_reported_as_one(include_str!("shaders/nv12_to_rgba.wgsl")),
        ));
        let composite = Arc::new(CompositeVideoFramePipeline::build_with_shader(
            device,
            false,
            false,
            || wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    with_width_reported_as_one(include_str!("shaders/composite-video-frame.wgsl"))
                        .into(),
                ),
            },
        ));
        layers.frame = FrameLayer::new(device, composite.clone());
        layers.display =
            DisplayLayer::new_with_all_shared_pipelines(device, converter, composite, false);
    }
    let output = FrameRenderer::new(&constants)
        .render_immediate(frames, uniforms, &cursor, true, &mut layers)
        .await
        .expect("rendered frame");
    output
        .data
        .chunks_exact(output.padded_bytes_per_row as usize)
        .take(output.height as usize)
        .flat_map(|row| row[..output.width as usize * 4].iter().copied())
        .collect()
}

#[tokio::test]
async fn video_and_browser_frame_survive_a_driver_reporting_the_wrong_width() {
    let expected = browser_framed_video(false).await;
    let actual = browser_framed_video(true).await;
    let wrong = expected
        .chunks_exact(4)
        .zip(actual.chunks_exact(4))
        .filter(|(expected, actual)| expected != actual)
        .count();
    assert_eq!(wrong, 0, "pixels changed, of {}", expected.len() / 4);
}

#[test]
fn preview_and_export_shaders_get_texture_sizes_from_uniforms() {
    for (name, shader) in [
        ("color-grade.wgsl", include_str!("shaders/color-grade.wgsl")),
        (
            "composite-video-frame.wgsl",
            include_str!("shaders/composite-video-frame.wgsl"),
        ),
        ("mask.wgsl", include_str!("shaders/mask.wgsl")),
        ("transition.wgsl", include_str!("shaders/transition.wgsl")),
        (
            "yuv420p_to_rgba.wgsl",
            include_str!("shaders/yuv420p_to_rgba.wgsl"),
        ),
    ] {
        assert!(!shader.contains("textureDimensions"), "{name}");
    }
}
