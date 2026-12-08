//! What a question shows while its answer is on the way: a small grid of
//! dots with a wave running through it, a light crossing the word, and the
//! seconds so far. It asks for frames only while it shows, and holds still
//! with reduced motion.

use std::{f32::consts::TAU, ops::Range, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, Div, HighlightStyle, Hsla, IntoElement, ParentElement,
    Styled, StyledText, div, ease_out_quint, px,
};

use crate::{i18n::tr, meetings_ui::documents::style::Palette};

/// One pass of the wave through the dots, in seconds.
const WAVE: f32 = 1.2;
/// How far behind its neighbour each diagonal of dots runs, in radians.
const LAG: f32 = 0.7;
/// One pass of the light across the word, in seconds.
const SWEEP: f32 = 1.8;
/// Half the light's width, in characters.
const BAND: f32 = 3.;

pub(super) const DOT_MIN: f32 = 0.2;
pub(super) const DOT_MAX: f32 = 0.95;
/// Every dot's strength while motion is reduced.
pub(super) const DOT_STILL: f32 = 0.55;

const DOT: f32 = 3.;
const DOT_GAP: f32 = 1.5;

/// How strong the dot at `row`, `col` is `t` seconds in.
pub(super) fn dot_alpha(row: usize, col: usize, t: f32, still: bool) -> f32 {
    if still {
        return DOT_STILL;
    }
    let wave = ((t / WAVE).fract() * TAU - (row + col) as f32 * LAG).sin() * 0.5 + 0.5;
    (DOT_MIN + (DOT_MAX - DOT_MIN) * wave).clamp(DOT_MIN, DOT_MAX)
}

/// How lit character `index` of `count` is `t` seconds in, from 0 (muted)
/// to 1 (full ink).
pub(super) fn shimmer(index: usize, count: usize, t: f32, still: bool) -> f32 {
    if still || count == 0 {
        return 0.;
    }
    let span = count as f32 + 2. * BAND;
    let centre = (t / SWEEP).fract() * span - BAND;
    let near = (1. - ((index as f32 + 0.5 - centre) / BAND).abs()).clamp(0., 1.);
    near * near * (3. - 2. * near)
}

/// The seconds counter, once a whole second has passed.
pub(super) fn elapsed_label(elapsed: Duration) -> Option<String> {
    let seconds = elapsed.as_secs();
    (seconds >= 1).then(|| tr::documents::ask::elapsed(seconds))
}

fn faded(color: Hsla, strength: f32) -> Hsla {
    Hsla {
        a: color.a * strength,
        ..color
    }
}

fn dot(color: Hsla) -> Div {
    div().size(px(DOT)).rounded(px(1.)).bg(color)
}

/// Each character's ink as the light crosses the word.
fn lit(word: &str, t: f32, muted: Hsla, text: Hsla) -> Vec<(Range<usize>, HighlightStyle)> {
    let count = word.chars().count();
    word.char_indices()
        .enumerate()
        .map(|(i, (at, c))| {
            let style = HighlightStyle {
                color: Some(muted.blend(faded(text, shimmer(i, count, t, false)))),
                ..Default::default()
            };
            (at..at + c.len_utf8(), style)
        })
        .collect()
}

pub(super) fn render(palette: &Palette, key: usize, elapsed: Duration, still: bool) -> AnyElement {
    let t = elapsed.as_secs_f32();
    let (muted, text, faint) = (palette.muted, palette.text, palette.faint);
    let mut dots = div().flex_shrink_0().flex().flex_col().gap(px(DOT_GAP));
    for row in 0..3 {
        let mut line = div().flex().gap(px(DOT_GAP));
        for col in 0..3 {
            line = line.child(dot(faded(muted, dot_alpha(row, col, t, still))));
        }
        dots = dots.child(line);
    }
    let word = tr::documents::ask::thinking();
    let label = if still {
        StyledText::new(word)
    } else {
        StyledText::new(word).with_highlights(lit(word, t, muted, text))
    };
    let counter = elapsed_label(elapsed).filter(|_| !still);
    let row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(muted)
        .child(dots)
        .child(label)
        .children(counter.map(|seconds| {
            div()
                .text_size(px(12.))
                .text_color(faint)
                .font_features(crate::editor_timeline::tabular_numerals())
                .child(seconds)
        }));
    if still {
        return row.into_any_element();
    }
    row.relative()
        .with_animation(
            ("ask-thinking-in", key),
            Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t).top(px((1. - t) * 4.)),
        )
        .into_any_element()
}
