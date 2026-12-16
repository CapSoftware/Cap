use super::*;
use cap_project::{BackgroundSource, ZoomSegment, ZoomSide};

const SCREEN: XY<u32> = XY { x: 160, y: 90 };
const OUTPUT: XY<u32> = XY { x: 640, y: 360 };
const FPS: u32 = 60;
const DURATION: f64 = 9.0;
const AMOUNT: f64 = 2.0;

async fn constants() -> RenderVideoConstants {
    let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "zoom-speed",
        "display": { "path": "display.mp4", "fps": FPS },
        "camera": null, "audio": null, "cursor": null
    }))
    .expect("metadata");
    let meta = recording_meta
        .studio_meta()
        .expect("studio metadata")
        .clone();
    RenderVideoConstants::new_with_options(
        RenderOptions {
            screen_size: SCREEN,
            camera_size: None,
            preserve_screen_alpha: false,
        },
        recording_meta,
        meta,
    )
    .await
    .expect("render constants")
}

/// White screen with a black square in the middle: the square's rendered
/// width tracks the zoom amount.
fn frames(time: f32) -> DecodedSegmentFrames {
    let mut data = Vec::with_capacity((SCREEN.x * SCREEN.y * 4) as usize);
    for y in 0..SCREEN.y {
        for x in 0..SCREEN.x {
            let inside = (70..90).contains(&x) && (35..55).contains(&y);
            data.extend_from_slice(if inside {
                &[0, 0, 0, 255]
            } else {
                &[255, 255, 255, 255]
            });
        }
    }
    DecodedSegmentFrames {
        screen_size: SCREEN,
        screen_frame: Some(DecodedFrame::new(data, SCREEN.x, SCREEN.y)),
        camera_frame: None,
        segment_time: time,
        recording_time: time,
        segment_has_camera: false,
        display_placeholder: false,
    }
}

fn segment(start: f64, end: f64, speed: Option<f64>) -> ZoomSegment {
    let mut segment: ZoomSegment = serde_json::from_value(serde_json::json!({
        "start": start, "end": end, "amount": AMOUNT,
        "mode": { "manual": { "x": 0.5, "y": 0.5 } }
    }))
    .expect("zoom segment");
    match speed {
        Some(speed) => {
            segment.in_speed = speed;
            segment.out_speed = speed;
        }
        None => segment.instant_animation = true,
    }
    segment
}

/// `None` cuts on that side.
fn sided(start: f64, end: f64, into: Option<f64>, out: Option<f64>) -> ZoomSegment {
    let mut segment = segment(start, end, Some(ZoomSegment::TRANSITION_SPEED_NORMAL));
    for (side, speed) in [(ZoomSide::In, into), (ZoomSide::Out, out)] {
        match speed {
            Some(speed) => segment.set_transition_speed(side, speed),
            None => segment.set_cut(side, true),
        }
    }
    segment
}

fn project(zoom_segments: Vec<ZoomSegment>) -> ProjectConfiguration {
    let mut project = ProjectConfiguration::default();
    project.background.source = BackgroundSource::Color {
        value: [0, 0, 255],
        alpha: 255,
    };
    project.background.padding = 0.0;
    project.background.rounding = 0.0;
    project.background.shadow = 0.0;
    project.cursor.hide = true;
    let mut timeline: cap_project::TimelineConfiguration =
        serde_json::from_value(serde_json::json!({
            "segments": [{ "start": 0.0, "end": DURATION, "timescale": 1.0 }],
            "zoomSegments": []
        }))
        .expect("timeline");
    timeline.zoom_segments = zoom_segments;
    project.timeline = Some(timeline);
    project
}

struct Rig<'a> {
    constants: &'a RenderVideoConstants,
    renderer: FrameRenderer<'a>,
    layers: RendererLayers,
}

impl<'a> Rig<'a> {
    fn new(constants: &'a RenderVideoConstants) -> Self {
        Self {
            constants,
            renderer: FrameRenderer::new(constants),
            layers: RendererLayers::new(&constants.device, &constants.queue),
        }
    }

    async fn render(&mut self, project: &ProjectConfiguration, frame_number: u32) -> RenderedFrame {
        let cursor = CursorEvents::default();
        let mut zoom = ZoomTransformTimeline::from_project(project, &cursor, DURATION, SCREEN);
        zoom.precompute();
        self.render_with_zoom(project, frame_number, &zoom).await
    }

    async fn render_with_zoom(
        &mut self,
        project: &ProjectConfiguration,
        frame_number: u32,
        zoom: &ZoomTransformTimeline,
    ) -> RenderedFrame {
        let cursor = CursorEvents::default();
        let time = frame_number as f32 / FPS as f32;
        let frames = frames(time);
        let uniforms = ProjectUniforms::new(
            self.constants,
            &Arc::new(project.clone()),
            frame_number,
            FPS,
            OUTPUT,
            &cursor,
            &frames,
            DURATION,
            zoom,
        );
        self.renderer
            .render_immediate(frames, uniforms, &cursor, true, &mut self.layers)
            .await
            .expect("rendered frame")
    }
}

fn pixel(frame: &RenderedFrame, x: u32, y: u32) -> [u8; 4] {
    let offset = (y * frame.padded_bytes_per_row + x * 4) as usize;
    <[u8; 4]>::try_from(&frame.data[offset..offset + 4]).expect("pixel")
}

/// Dark pixels along the middle row: the square's rendered width.
fn square_width(frame: &RenderedFrame) -> u32 {
    let y = frame.height / 2;
    (0..frame.width)
        .filter(|&x| pixel(frame, x, y)[..3].iter().all(|channel| *channel < 128))
        .count() as u32
}

fn max_difference(a: &RenderedFrame, b: &RenderedFrame) -> u8 {
    let mut worst = 0;
    for y in 0..a.height {
        for x in 0..a.width {
            let (pa, pb) = (pixel(a, x, y), pixel(b, x, y));
            for channel in 0..4 {
                worst = worst.max(pa[channel].abs_diff(pb[channel]));
            }
        }
    }
    worst
}

#[tokio::test]
async fn sparse_export_keeps_the_same_pixels_as_a_continuous_zoom() {
    let constants = constants().await;
    let mut reference = Rig::new(&constants);
    let mut export = Rig::new(&constants);
    let mut project = project(vec![
        segment(1.0, 4.0, Some(0.5)),
        sided(4.2, 6.0, Some(1.5), None),
        segment(7.0, 8.0, None),
    ]);
    project.screen_movement_spring.damping = 1.0;
    project.screen_motion_blur = 1.0;
    let cursor = CursorEvents::default();
    for window in [65..68, 249..254, 358..363, 419..422] {
        let mut zoom = ZoomTransformTimeline::from_project(&project, &cursor, DURATION, SCREEN);
        for frame in window {
            let expected = reference.render(&project, frame).await;
            let actual = export
                .render_with_zoom(&project, frame, zoom.prepare_export_frame(frame, FPS))
                .await;
            assert_eq!(max_difference(&expected, &actual), 0, "frame {frame}");
        }
    }
}

const SPEEDS: [(&str, Option<f64>); 4] = [
    ("slow", Some(ZoomSegment::TRANSITION_SPEED_SLOW)),
    ("normal", Some(ZoomSegment::TRANSITION_SPEED_NORMAL)),
    ("fast", Some(ZoomSegment::TRANSITION_SPEED_FAST)),
    ("instant", None),
];

#[tokio::test]
async fn zoom_speeds_render_in_order_and_meet_at_rest() {
    let constants = constants().await;
    let mut rig = Rig::new(&constants);
    let start_frame = FPS;
    let end_frame = 4 * FPS;
    let unzoomed = rig.render(&project(Vec::new()), start_frame).await;
    let rest_width = square_width(&unzoomed);
    assert!(rest_width > 0, "the square is visible unzoomed");

    let mut entering = Vec::new();
    let mut leaving = Vec::new();
    let mut landed = None;
    for (name, speed) in SPEEDS {
        let project = project(vec![segment(1.0, 4.0, speed)]);

        let first = rig.render(&project, start_frame).await;
        assert!(
            max_difference(&first, &unzoomed) <= 1,
            "{name}: start frame differs from the unzoomed frame"
        );

        let rest = rig.render(&project, start_frame + 165).await;
        let width = square_width(&rest);
        assert!(width > rest_width * 3 / 2, "{name}: zoom never landed");
        match &landed {
            None => landed = Some(rest),
            Some(landed) => assert!(
                max_difference(&rest, landed) <= 1,
                "{name}: landed zoom differs from slow's"
            ),
        }

        entering.push((
            name,
            square_width(&rig.render(&project, start_frame + 6).await),
        ));
        leaving.push((
            name,
            square_width(&rig.render(&project, end_frame + 6).await),
        ));

        let after = rig.render(&project, end_frame + 240).await;
        assert!(
            max_difference(&after, &unzoomed) <= 1,
            "{name}: did not return to the unzoomed frame"
        );
    }

    // 100 ms into the zoom-in a faster speed is further in.
    for pair in entering.windows(2) {
        assert!(pair[0].1 < pair[1].1, "zoom-in order: {entering:?}");
    }
    // 100 ms into the zoom-out a faster speed is further out, and an instant
    // zoom is already fully out.
    for pair in leaving.windows(2) {
        assert!(pair[0].1 > pair[1].1, "zoom-out order: {leaving:?}");
    }
    assert_eq!(leaving[3].1, rest_width, "instant zoom-out: {leaving:?}");
}

#[tokio::test]
async fn each_side_of_a_zoom_renders_at_its_own_speed() {
    let constants = constants().await;
    let mut rig = Rig::new(&constants);
    let start_frame = FPS;
    let end_frame = 4 * FPS;
    let slow = Some(ZoomSegment::TRANSITION_SPEED_SLOW);
    let fast = Some(ZoomSegment::TRANSITION_SPEED_FAST);

    let normal = project(vec![segment(1.0, 4.0, Some(1.0))]);
    let cut_in_slow_out = project(vec![sided(1.0, 4.0, None, slow)]);
    let fast_in_slow_out = project(vec![sided(1.0, 4.0, fast, slow)]);
    let slow_in_cut_out = project(vec![sided(1.0, 4.0, slow, None)]);

    let unzoomed = rig.render(&project(Vec::new()), start_frame).await;
    let landed = rig.render(&normal, start_frame + 165).await;
    let normal_entering = square_width(&rig.render(&normal, start_frame + 6).await);
    let normal_leaving = square_width(&rig.render(&normal, end_frame + 6).await);

    let cut = rig.render(&cut_in_slow_out, start_frame + 2).await;
    assert!(
        max_difference(&cut, &landed) <= 1,
        "a cut in is not fully zoomed two frames on"
    );
    let entering = square_width(&rig.render(&fast_in_slow_out, start_frame + 6).await);
    assert!(
        entering > normal_entering,
        "fast in {entering} vs normal {normal_entering}"
    );
    let entering = square_width(&rig.render(&slow_in_cut_out, start_frame + 6).await);
    assert!(
        entering < normal_entering,
        "slow in {entering} vs normal {normal_entering}"
    );

    let slow_leaving = rig.render(&cut_in_slow_out, end_frame + 6).await;
    assert!(
        square_width(&slow_leaving) > normal_leaving,
        "slow out {} vs normal {normal_leaving}",
        square_width(&slow_leaving)
    );
    let also_slow_leaving = rig.render(&fast_in_slow_out, end_frame + 6).await;
    assert!(
        max_difference(&slow_leaving, &also_slow_leaving) <= 1,
        "the way in changed a slow move out"
    );
    let cut = rig.render(&slow_in_cut_out, end_frame + 2).await;
    assert!(
        max_difference(&cut, &unzoomed) <= 1,
        "a cut out is not back at the full frame two frames on"
    );
}
