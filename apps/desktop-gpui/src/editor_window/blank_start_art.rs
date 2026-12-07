//! The picture on an empty project's slate: three clips slide onto a small
//! timeline, a sound settles under them and the playhead sweeps across. It is
//! painted from a handful of quads in the timeline's own colours, plays a few
//! times and then holds still. It never plays with reduced motion, settles
//! soon after the window loses focus or hides, and is gone once anything is
//! added, so an open empty project costs nothing while idle.

use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, Corners, Edges, Hsla, IntoElement, ParentElement as _, Pixels, Render, Rgba,
    Styled as _, Window, div, point, px, size,
};

use crate::editor_timeline::track_color;
use crate::theme::{Theme, mix, rgba_alpha};

pub(super) const WIDTH: f32 = 264.;
pub(super) const HEIGHT: f32 = 72.;

/// Clips land one after another, then the sound, then the playhead appears.
const INTRO: f32 = 1.5;
/// One sweep of the playhead, from rest back to rest.
const SWEEP: f32 = 4.6;
/// Sweeps after the clips land, and after the window comes back to the front.
const FIRST_SWEEPS: u32 = 2;
const WAKE_SWEEPS: u32 = 1;
/// How long the picture keeps going behind another window before it settles.
const BACKGROUND_GRACE: Duration = Duration::from_millis(2500);

const VIDEO_TOP: f32 = 10.;
const VIDEO_HEIGHT: f32 = 32.;
const AUDIO_TOP: f32 = 48.;
const AUDIO_HEIGHT: f32 = 20.;
const LANE_RADIUS: f32 = 8.;
const CLIP_RADIUS: f32 = 6.;
/// Left edge and width of each clip on the video lane.
const CLIPS: [(f32, f32); 3] = [(0., 96.), (100., 64.), (168., 52.)];
const CLIPS_END: f32 = 220.;
const AUDIO_WIDTH: f32 = 156.;
/// Where a dropped file would land: the free end of the video lane.
const SLOT: (f32, f32) = (224., 40.);
const CLIP_TRAVEL: f32 = 44.;

/// Everything that moves, in lane units: offsets in points, the rest 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    clip_offset: [f32; 3],
    clip_alpha: [f32; 3],
    audio: f32,
    playhead: f32,
    playhead_alpha: f32,
}

impl Pose {
    /// The still picture: what reduced motion shows, and where every run ends.
    pub(super) const REST: Self = Self {
        clip_offset: [0.; 3],
        clip_alpha: [1.; 3],
        audio: 1.,
        playhead: 0.,
        playhead_alpha: 1.,
    };
}

fn progress(t: f32, start: f32, length: f32) -> f32 {
    ((t - start) / length).clamp(0., 1.)
}

fn ease_out_cubic(p: f32) -> f32 {
    1. - (1. - p).powi(3)
}

/// A soft spring: overshoots by a few points and settles.
fn ease_out_back(p: f32) -> f32 {
    const C1: f32 = 1.2;
    const C3: f32 = C1 + 1.;
    1. + C3 * (p - 1.).powi(3) + C1 * (p - 1.).powi(2)
}

fn ease_in_out_sine(p: f32) -> f32 {
    -((std::f32::consts::PI * p).cos() - 1.) / 2.
}

fn intro_pose(t: f32) -> Pose {
    let mut pose = Pose::REST;
    for index in 0..3 {
        let p = progress(t, 0.12 + index as f32 * 0.16, 0.52);
        pose.clip_offset[index] = (1. - ease_out_back(p)) * CLIP_TRAVEL;
        pose.clip_alpha[index] = (p * 2.2).min(1.);
    }
    pose.audio = ease_out_cubic(progress(t, 0.62, 0.6));
    pose.playhead_alpha = ease_out_cubic(progress(t, 1.1, 0.4));
    pose
}

fn sweep_pose(t: f32) -> Pose {
    let mut pose = Pose::REST;
    match t {
        t if t < 0.35 => {}
        t if t < 3.15 => pose.playhead = ease_in_out_sine(progress(t, 0.35, 2.8)),
        t if t < 3.55 => pose.playhead = 1.,
        t if t < 3.85 => {
            pose.playhead = 1.;
            pose.playhead_alpha = 1. - progress(t, 3.55, 0.3);
        }
        t if t < 4.15 => pose.playhead_alpha = ease_out_cubic(progress(t, 3.85, 0.3)),
        _ => {}
    }
    pose
}

/// The pose `t` seconds into a run, and whether the run is over.
pub(super) fn frame(t: f32, intro: bool, sweeps: u32) -> (Pose, bool) {
    let t = t.max(0.);
    let lead = if intro { INTRO } else { 0. };
    if t < lead {
        return (intro_pose(t), false);
    }
    let t = t - lead;
    if t >= sweeps as f32 * SWEEP {
        return (Pose::REST, true);
    }
    (sweep_pose(t % SWEEP), false)
}

/// The sweeps a run may still finish after being asked to settle at `t`:
/// the one in progress, or none while the clips are still landing.
fn sweeps_begun(t: f32, intro: bool) -> u32 {
    let lead = if intro { INTRO } else { 0. };
    if t < lead {
        0
    } else {
        ((t - lead) / SWEEP).floor() as u32 + 1
    }
}

struct Run {
    start: Option<Instant>,
    intro: bool,
    sweeps: u32,
}

pub(super) struct BlankStartArt {
    theme: Theme,
    hot: bool,
    run: Option<Run>,
    inactive_since: Option<Instant>,
}

impl BlankStartArt {
    pub(super) fn new(theme: Theme) -> Self {
        Self {
            theme,
            hot: false,
            run: Some(Run {
                start: None,
                intro: true,
                sweeps: FIRST_SWEEPS,
            }),
            inactive_since: None,
        }
    }

    /// Takes the editor's look and whether files are over the window. Read on
    /// the next render, which the slate's own render is about to do.
    pub(super) fn set_state(&mut self, theme: Theme, hot: bool) {
        self.theme = theme;
        self.hot = hot;
    }

    /// One more sweep when the window comes back to the front after the
    /// picture settled. Whether the clips landed is not repeated.
    pub(super) fn wake(&mut self) -> bool {
        if self.run.is_some() {
            return false;
        }
        self.run = Some(Run {
            start: None,
            intro: false,
            sweeps: WAKE_SWEEPS,
        });
        true
    }

    /// The pose for this frame, asking for the next one only while a run
    /// still has somewhere to go.
    fn advance(&mut self, now: Instant, active: bool, reduce_motion: bool) -> (Pose, bool) {
        if active {
            self.inactive_since = None;
        } else if self.inactive_since.is_none() {
            self.inactive_since = Some(now);
        }
        let Some(run) = self.run.as_mut().filter(|_| !reduce_motion) else {
            self.run = None;
            return (Pose::REST, false);
        };
        let start = *run.start.get_or_insert(now);
        let t = now.saturating_duration_since(start).as_secs_f32();
        if self
            .inactive_since
            .is_some_and(|since| now.saturating_duration_since(since) >= BACKGROUND_GRACE)
        {
            run.sweeps = run.sweeps.min(sweeps_begun(t, run.intro));
        }
        let (pose, done) = frame(t, run.intro, run.sweeps);
        if done {
            self.run = None;
        }
        (pose, !done)
    }
}

impl Render for BlankStartArt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pose, more) = self.advance(
            Instant::now(),
            window.is_window_active(),
            cx.reduce_motion(),
        );
        if more {
            window.request_animation_frame();
        }
        let theme = self.theme;
        let hot = self.hot;
        div().flex_none().w(px(WIDTH)).h(px(HEIGHT)).child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| paint(bounds, &theme, pose, hot, window),
            )
            .size_full(),
        )
    }
}

fn at(bounds: Bounds<Pixels>, x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(
        bounds.origin + point(px(x), px(y)),
        size(px(width.max(0.)), px(height.max(0.))),
    )
}

/// A timeline piece: the segment gradient, faded by `alpha`, with its lit
/// top edge, brightened while the playhead is over it.
fn paint_piece(
    window: &mut Window,
    theme: &Theme,
    bounds: Bounds<Pixels>,
    color: u32,
    alpha: f32,
    lit: bool,
) {
    if alpha <= 0. || bounds.size.width <= px(0.) {
        return;
    }
    let (top, bottom) = theme.editor.seg_gradient(gpui::rgb(color));
    let lift = |color: Rgba| {
        let color = if lit {
            mix(color, gpui::rgb(0xffffff), 0.1)
        } else {
            color
        };
        rgba_alpha(color, alpha)
    };
    let radius = Corners::all(px(CLIP_RADIUS));
    window.paint_quad(
        gpui::fill(
            bounds,
            gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(Hsla::from(lift(top)), 0.),
                gpui::linear_color_stop(Hsla::from(lift(bottom)), 1.),
            ),
        )
        .corner_radii(radius),
    );
    window.paint_quad(gpui::quad(
        bounds,
        radius,
        gpui::transparent_black(),
        Edges {
            top: px(1.),
            ..Edges::default()
        },
        gpui::hsla(0., 0., 1., 0.22 * alpha),
        gpui::BorderStyle::Solid,
    ));
}

/// A waveform's bar heights, fixed so every frame draws the same sound.
fn wave_height(index: usize) -> f32 {
    let i = index as f32;
    3. + 11. * ((i * 0.9).sin() * (i * 0.37 + 0.6).cos()).abs()
}

fn paint(bounds: Bounds<Pixels>, theme: &Theme, pose: Pose, hot: bool, window: &mut Window) {
    let editor = theme.editor;
    let lane = Hsla::from(editor.ctl);
    let lane_radius = Corners::all(px(LANE_RADIUS));
    for (top, height) in [(VIDEO_TOP, VIDEO_HEIGHT), (AUDIO_TOP, AUDIO_HEIGHT)] {
        window.paint_quad(
            gpui::fill(at(bounds, 0., top, WIDTH, height), lane).corner_radii(lane_radius),
        );
    }

    let playhead_x = pose.playhead * CLIPS_END;
    let playing = pose.playhead_alpha > 0. && pose.playhead > 0.;
    for (index, (left, width)) in CLIPS.into_iter().enumerate() {
        let lit = playing && playhead_x >= left && playhead_x <= left + width;
        paint_piece(
            window,
            theme,
            at(
                bounds,
                left + pose.clip_offset[index],
                VIDEO_TOP,
                width,
                VIDEO_HEIGHT,
            ),
            track_color::CLIP,
            pose.clip_alpha[index],
            lit,
        );
    }

    let audio_width = AUDIO_WIDTH * pose.audio;
    if audio_width > 1. {
        let audio_lit = playing && playhead_x <= audio_width;
        paint_piece(
            window,
            theme,
            at(bounds, 0., AUDIO_TOP, audio_width, AUDIO_HEIGHT),
            track_color::AUDIO,
            pose.audio.min(1.),
            audio_lit,
        );
        let ink = gpui::hsla(0., 0., 1., 0.55 * pose.audio);
        let middle = AUDIO_TOP + AUDIO_HEIGHT / 2.;
        let mut x = 6.;
        let mut index = 0;
        while x + 2. < audio_width - 4. {
            let height = wave_height(index).min(AUDIO_HEIGHT - 6.);
            window.paint_quad(
                gpui::fill(at(bounds, x, middle - height / 2., 2., height), ink)
                    .corner_radii(Corners::all(px(1.))),
            );
            x += 4.;
            index += 1;
        }
    }

    if hot {
        let accent = editor.accent;
        let slot = at(bounds, SLOT.0, VIDEO_TOP, SLOT.1, VIDEO_HEIGHT);
        window.paint_quad(gpui::quad(
            slot,
            Corners::all(px(CLIP_RADIUS)),
            Hsla::from(rgba_alpha(accent, 0.14)),
            Edges::all(px(1.5)),
            Hsla::from(accent),
            gpui::BorderStyle::Dashed,
        ));
        let center_x = SLOT.0 + SLOT.1 / 2.;
        let center_y = VIDEO_TOP + VIDEO_HEIGHT / 2.;
        for (width, height) in [(10., 2.), (2., 10.)] {
            window.paint_quad(
                gpui::fill(
                    at(
                        bounds,
                        center_x - width / 2.,
                        center_y - height / 2.,
                        width,
                        height,
                    ),
                    Hsla::from(accent),
                )
                .corner_radii(Corners::all(px(1.))),
            );
        }
    }

    if pose.playhead_alpha > 0. {
        let color = Hsla::from(editor.playhead).opacity(pose.playhead_alpha);
        let x = playhead_x.clamp(1., CLIPS_END - 1.);
        window.paint_quad(gpui::fill(at(bounds, x - 1., 4., 2., HEIGHT - 4.), color));
        window.paint_quad(
            gpui::fill(at(bounds, x - 4., 0., 8., 8.), color).corner_radii(Corners::all(px(4.))),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clips_land_and_the_picture_comes_to_rest() {
        let (start, done) = frame(0., true, FIRST_SWEEPS);
        assert!(!done);
        assert!(start.clip_alpha.iter().all(|alpha| *alpha == 0.));
        assert_eq!(start.audio, 0.);
        let (landed, done) = frame(INTRO, true, FIRST_SWEEPS);
        assert!(!done);
        assert_eq!(landed, Pose::REST);
        let total = INTRO + FIRST_SWEEPS as f32 * SWEEP + 0.001;
        assert_eq!(frame(total, true, FIRST_SWEEPS), (Pose::REST, true));
        assert_eq!(frame(total + 60., true, FIRST_SWEEPS).1, true);
    }

    #[test]
    fn every_sweep_ends_where_it_began() {
        let (end, _) = frame(SWEEP - 0.001, false, 1);
        assert_eq!(end, Pose::REST);
        let (middle, _) = frame(SWEEP / 3., false, 1);
        assert!(middle.playhead > 0. && middle.playhead < 1.);
    }

    #[test]
    fn a_clip_overshoots_a_little_and_never_runs_backwards_past_its_start() {
        let offsets: Vec<f32> = (0..=150)
            .map(|step| intro_pose(step as f32 / 100.).clip_offset[0])
            .collect();
        assert!(offsets.iter().all(|offset| *offset <= CLIP_TRAVEL + 0.001));
        let overshoot = offsets.iter().cloned().fold(f32::MAX, f32::min);
        assert!(overshoot < 0. && overshoot > -6., "{overshoot}");
    }

    #[test]
    fn reduced_motion_shows_the_still_and_asks_for_no_frames() {
        let mut art = BlankStartArt::new(Theme::light());
        assert_eq!(art.advance(Instant::now(), true, true), (Pose::REST, false));
        assert!(art.run.is_none());
    }

    #[test]
    fn a_run_stops_asking_for_frames_once_it_ends() {
        let mut art = BlankStartArt::new(Theme::light());
        let start = Instant::now();
        assert!(art.advance(start, true, false).1);
        let end = start + Duration::from_secs_f32(INTRO + FIRST_SWEEPS as f32 * SWEEP + 0.1);
        assert_eq!(art.advance(end, true, false), (Pose::REST, false));
        assert!(art.run.is_none());
        assert!(art.wake());
        assert!(!art.wake());
    }

    #[test]
    fn behind_other_windows_it_finishes_the_sweep_it_is_in_then_settles() {
        let mut art = BlankStartArt::new(Theme::light());
        let start = Instant::now();
        art.advance(start, true, false);
        let into_first_sweep = start + Duration::from_secs_f32(INTRO + 0.5);
        assert!(art.advance(into_first_sweep, false, false).1);
        let past_grace = into_first_sweep + BACKGROUND_GRACE;
        assert!(art.advance(past_grace, false, false).1);
        assert_eq!(art.run.as_ref().map(|run| run.sweeps), Some(1));
        let first_sweep_over = start + Duration::from_secs_f32(INTRO + SWEEP + 0.01);
        assert_eq!(
            art.advance(first_sweep_over, false, false),
            (Pose::REST, false)
        );
    }

    #[test]
    fn opened_behind_other_windows_it_plays_one_sweep_at_most() {
        let mut art = BlankStartArt::new(Theme::light());
        let start = Instant::now();
        assert!(art.advance(start, false, false).1);
        assert!(art.advance(start + BACKGROUND_GRACE, false, false).1);
        assert_eq!(art.run.as_ref().map(|run| run.sweeps), Some(1));
        let over = start + Duration::from_secs_f32(INTRO + SWEEP + 0.01);
        assert_eq!(art.advance(over, false, false), (Pose::REST, false));
    }
}
