use super::*;
use crate::{
    CursorEvents, DecodedSegmentFrames, ProjectConfiguration, RecordingMeta, RenderOptions,
    RenderVideoConstants, XY, ZoomTransformTimeline,
    frame_pipeline::{finish_encoder, flush_pending_readback},
    layers::AnimatedGradientLayer,
};
use cap_project::{AnimatedGradientConfig, AnimatedGradientStyle};

async fn setup() -> (RenderVideoConstants, ProjectUniforms) {
    let recording: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "blur", "display": {"path": "unused.mp4", "fps": 30},
        "camera": null, "audio": null, "cursor": null
    }))
    .unwrap();
    let meta = recording.studio_meta().unwrap().clone();
    let screen_size = XY::new(768, 960);
    let constants = RenderVideoConstants::new_with_options(
        RenderOptions {
            screen_size,
            camera_size: None,
            preserve_screen_alpha: false,
        },
        recording,
        meta,
    )
    .await
    .unwrap();
    let adapter = constants._adapter.get_info();
    eprintln!("{} {:?}", adapter.name, adapter.backend);
    let project = std::sync::Arc::new(ProjectConfiguration::default());
    let cursor = CursorEvents::default();
    let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 30.0, screen_size);
    let uniforms = ProjectUniforms::new(
        &constants,
        &project,
        90,
        30,
        screen_size,
        &cursor,
        &DecodedSegmentFrames {
            screen_size,
            screen_frame: None,
            camera_frame: None,
            segment_time: 3.0,
            recording_time: 3.0,
            segment_has_camera: false,
            display_placeholder: false,
        },
        30.0,
        &zoom,
    );
    (constants, uniforms)
}

struct Comparison<'a> {
    constants: &'a RenderVideoConstants,
    session: RenderSession,
    layer: BlurLayer,
    reference: BlurLayer,
}

impl<'a> Comparison<'a> {
    fn new(constants: &'a RenderVideoConstants, size: (u32, u32)) -> Self {
        let device = &constants.device;
        Self {
            constants,
            session: RenderSession::new(device, size.0, size.1),
            layer: BlurLayer::new(device),
            reference: BlurLayer::new(device),
        }
    }

    fn prepare(&mut self, amount: f64) {
        let size = self.session.current_texture().size();
        let queue = &self.constants.queue;
        self.layer
            .prepare_blur(queue, (size.width, size.height), amount);
        let sigma = amount as f32 / 100.0 * size.height as f32 * 0.025;
        self.reference.blur_amount = if amount > 0.1 { amount } else { 0.0 };
        queue.write_buffer(
            &self.reference.uniforms,
            0,
            bytemuck::bytes_of(&BlurUniforms::new(sigma, 1)),
        );
    }

    fn encode(
        &mut self,
        gradient: Option<&AnimatedGradientLayer>,
        reference: bool,
    ) -> wgpu::CommandEncoder {
        let device = &self.constants.device;
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut passes = LayerPasses {
                encoder: &mut encoder,
                open: None,
                split: false,
            };
            let current = self.session.current_texture_view();
            let other = self.session.other_texture_view();
            if let Some(gradient) = gradient {
                gradient
                    .render(passes.pass(current, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
            }
            let layer = if reference {
                &mut self.reference
            } else {
                &mut self.layer
            };
            layer.retain_views([current, other]);
            layer.render(device, &mut passes, &self.session);
        }
        encoder
    }

    async fn pixels(
        &mut self,
        uniforms: &ProjectUniforms,
        gradient: Option<&AnimatedGradientLayer>,
        reference: bool,
    ) -> Vec<u8> {
        let device = &self.constants.device;
        let queue = &self.constants.queue;
        let texture = self.session.current_texture();
        let (width, height) = uniforms.output_size;
        if gradient.is_none() {
            let edges = image::RgbaImage::from_fn(width, height, |x, y| {
                let high = x == 0 || (x > width / 2 + 2 && x + 1 < width);
                let diagonal = x + y > (width + height) / 2;
                image::Rgba([
                    if high { 255 } else { 0 },
                    if diagonal { 255 } else { 0 },
                    193,
                    255,
                ])
            });
            queue.write_texture(
                texture.as_image_copy(),
                &edges,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: Some(height),
                },
                texture.size(),
            );
        }
        let encoder = self.encode(gradient, reference);
        finish_encoder(&mut self.session, device, queue, uniforms, encoder)
            .await
            .unwrap();
        let frame = flush_pending_readback(&mut self.session, device)
            .await
            .unwrap()
            .unwrap();
        frame
            .data
            .chunks_exact(frame.padded_bytes_per_row as usize)
            .flat_map(|row| row[..width as usize * 4].iter().copied())
            .collect()
    }
}

fn gradient(
    constants: &RenderVideoConstants,
    uniforms: &ProjectUniforms,
    style: AnimatedGradientStyle,
) -> AnimatedGradientLayer {
    let config = AnimatedGradientConfig {
        style,
        ..Default::default()
    };
    let mut layer = AnimatedGradientLayer::new(&constants.device, config, uniforms);
    let mut encoder = constants.device.create_command_encoder(&Default::default());
    layer.render_surface(&mut encoder);
    constants.queue.submit([encoder.finish()]);
    layer
}

fn compare(name: &str, amount: f64, actual: &[u8], expected: &[u8], limits: (u8, f64)) {
    assert_eq!(actual.len(), expected.len());
    assert!(!actual.is_empty());
    let mut max = 0;
    let mut sum = 0;
    for (a, b) in actual.chunks_exact(4).zip(expected.chunks_exact(4)) {
        assert_eq!(a[3], 255);
        for (&left, &right) in a[..3].iter().zip(b) {
            let delta = left.abs_diff(right);
            max = max.max(delta);
            sum += u64::from(delta).pow(2);
        }
    }
    let rms = (sum as f64 / (actual.len() / 4 * 3) as f64).sqrt();
    assert!(
        max <= limits.0 && rms <= limits.1,
        "{name} at {amount:.4} has max error {max} and RMS {rms:.4}"
    );
}

#[tokio::test]
async fn background_blur_tracks_full_resolution_and_crosses_levels_smoothly() {
    let (constants, mut uniforms) = setup().await;
    uniforms.output_size = (768, 960);
    let mut comparison = Comparison::new(&constants, uniforms.output_size);
    for (name, style, limits) in [
        ("smooth", Some(AnimatedGradientStyle::Smooth), (3, 0.75)),
        ("dither", Some(AnimatedGradientStyle::Dither), (6, 1.0)),
        ("edges", None, (8, 1.0)),
    ] {
        let gradient = style.map(|style| gradient(&constants, &uniforms, style));
        let gradient = gradient.as_ref();
        for (amount, scale) in [
            (0.0, 1),
            (0.1, 1),
            (5.0, 1),
            (10.0, 1),
            (25.0, 2),
            (40.0, 4),
            (50.0, 4),
            (75.0, 4),
            (100.0, 4),
        ] {
            comparison.prepare(amount);
            let actual = comparison.pixels(&uniforms, gradient, false).await;
            let expected = comparison.pixels(&uniforms, gradient, true).await;
            assert_eq!(comparison.layer.scale, scale);
            if gradient.is_none() {
                assert!(actual.chunks_exact(4).all(|pixel| pixel[2] == 193));
                if scale > 1 {
                    assert!((1..255).contains(&actual[0]));
                }
            }
            let bounds = if scale == 1 { (0, 0.0) } else { limits };
            compare(name, amount, &actual, &expected, bounds);
        }
        for sigma in [4.0, 8.0] {
            let amount = |sigma: f64| sigma * 4000.0 / f64::from(uniforms.output_size.1);
            comparison.prepare(amount(sigma - 0.001));
            let before = comparison.pixels(&uniforms, gradient, false).await;
            comparison.prepare(amount(sigma + 0.001));
            let after = comparison.pixels(&uniforms, gradient, false).await;
            let expected = comparison.pixels(&uniforms, gradient, true).await;
            compare(name, amount(sigma + 0.001), &after, &expected, limits);
            compare(name, amount(sigma), &before, &after, (3, 0.75));
        }
    }
    assert_eq!(comparison.layer.bind_groups_created(), 2);
    assert_eq!(
        comparison.layer.reduced.as_ref().unwrap().groups.created(),
        2
    );
    uniforms.output_size = (317, 1441);
    comparison
        .session
        .update_texture_size(&constants.device, 317, 1441);
    comparison.prepare(100.0);
    let actual = comparison.pixels(&uniforms, None, false).await;
    let expected = comparison.pixels(&uniforms, None, true).await;
    compare("resized edges", 100.0, &actual, &expected, (12, 2.0));
    assert_eq!(comparison.layer.scale, 4);
    assert_eq!(
        comparison.layer.reduced.as_ref().unwrap().groups.created(),
        2
    );
    comparison.prepare(0.0);
    let unchanged = comparison.pixels(&uniforms, None, true).await;
    for amount in [0.0, f64::NAN] {
        comparison.prepare(amount);
        assert!(comparison.layer.reduced.is_none());
        let actual = comparison.pixels(&uniforms, None, false).await;
        assert_eq!(actual, unchanged);
    }
}

#[tokio::test]
#[ignore = "GPU timing benchmark"]
async fn benchmark_background_blur() {
    let (constants, mut uniforms) = setup().await;
    for size in [(1920, 1080), (3840, 2160)] {
        uniforms.output_size = size;
        let mut comparison = Comparison::new(&constants, size);
        comparison.prepare(40.0);
        let gradients = [0, 90].map(|frame| {
            uniforms.frame_number = frame;
            gradient(&constants, &uniforms, AnimatedGradientStyle::Smooth)
        });
        let mut batch = |reference, frames| {
            let start = std::time::Instant::now();
            for i in 0..frames {
                constants.queue.submit([comparison
                    .encode(Some(&gradients[i % 2]), reference)
                    .finish()]);
            }
            constants.device.poll(wgpu::PollType::Wait).unwrap();
            start.elapsed().as_secs_f64() * 1000.0 / frames as f64
        };
        batch(true, 2);
        batch(false, 2);
        let mut measure = |reference| {
            let mut samples = [(); 5].map(|()| batch(reference, 10));
            samples.sort_by(f64::total_cmp);
            samples[2]
        };
        let old = measure(true);
        let new = measure(false);
        eprintln!(
            "{size:?} blur=40 reference={old:.3}ms reduced={new:.3}ms speedup={:.2}x",
            old / new
        );
    }
}
