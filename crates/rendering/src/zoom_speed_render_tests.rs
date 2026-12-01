use super::*;
use cap_project::{BackgroundSource, ZoomSegment};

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
        Some(speed) => segment.transition_speed = speed,
        None => segment.instant_animation = true,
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
            &zoom,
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

        // On the segment's first frame nothing has moved yet.
        let first = rig.render(&project, start_frame).await;
        assert!(
            max_difference(&first, &unzoomed) <= 1,
            "{name}: start frame differs from the unzoomed frame"
        );

        // Well inside the segment every speed has landed on the same zoom.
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

        // Long after the segment everyone is back at rest.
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
async fn instant_zoom_cuts_on_frame_boundaries_without_blend_or_blur() {
    let constants = constants().await;
    let mut rig = Rig::new(&constants);
    // Bounds between 8 ms simulation steps and between 60 fps frames.
    let (start, end) = (1.005, 2.013);
    let mut instant = project(vec![segment(start, end, None)]);
    instant.screen_motion_blur = 1.0;
    let mut unzoomed_project = project(Vec::new());
    unzoomed_project.screen_motion_blur = 1.0;

    let unzoomed = rig.render(&unzoomed_project, 75).await;
    let zoomed = rig.render(&instant, 90).await;
    assert!(square_width(&zoomed) > square_width(&unzoomed) * 3 / 2);

    // Frames 60 and 120 sit just before each bound, 61 and 121 just after.
    for (frame, expected, label) in [
        (60, &unzoomed, "last frame before the cut in"),
        (61, &zoomed, "first frame after the cut in"),
        (62, &zoomed, "second frame after the cut in"),
        (120, &zoomed, "last frame before the cut out"),
        (121, &unzoomed, "first frame after the cut out"),
        (122, &unzoomed, "second frame after the cut out"),
    ] {
        let rendered = rig.render(&instant, frame).await;
        let difference = max_difference(&rendered, expected);
        assert!(difference <= 1, "{label}: differs by {difference}");
    }
}
