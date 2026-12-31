use std::borrow::Cow;

use cap_project::{
    MaskKind, MaskScalarKeyframe, MaskSegment, MaskVectorKeyframe, XY, mask_effect_contract,
};

use crate::{MaskRenderMode, PreparedMask};

const MASK_EFFECT_BASE_HEIGHT: f32 = 1080.0;
/// A sensitive mask's effect is sized from its box's shorter side as well as
/// from the chosen amount.
const BLUR_SIGMA_PER_SHORT_SIDE: f32 = 0.38;
const PIXEL_CELL_PER_SHORT_SIDE: f32 = 0.5;
/// The blur shader's reach in standard deviations.
pub(crate) const BLUR_REACH_SIGMAS: f32 = 3.0;

fn sorted_by_time<T: Clone>(keys: &[T], time: impl Fn(&T) -> f64) -> Cow<'_, [T]> {
    if keys.is_sorted_by(|a, b| time(a) <= time(b)) {
        return Cow::Borrowed(keys);
    }

    let mut sorted = keys.to_vec();
    sorted.sort_by(|a, b| {
        time(a)
            .partial_cmp(&time(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Cow::Owned(sorted)
}

fn interpolate_vector(base: XY<f64>, keys: &[MaskVectorKeyframe], time: f64) -> XY<f64> {
    if keys.is_empty() {
        return base;
    }

    let sorted = sorted_by_time(keys, |key| key.time);

    if time <= sorted[0].time {
        return XY::new(sorted[0].x, sorted[0].y);
    }

    for window in sorted.windows(2) {
        let prev = &window[0];
        let next = &window[1];
        if time <= next.time {
            let span = (next.time - prev.time).max(1e-6);
            let t = ((time - prev.time) / span).clamp(0.0, 1.0);
            let x = prev.x + (next.x - prev.x) * t;
            let y = prev.y + (next.y - prev.y) * t;
            return XY::new(x, y);
        }
    }

    let last = sorted.last().unwrap();
    XY::new(last.x, last.y)
}

fn interpolate_scalar(base: f64, keys: &[MaskScalarKeyframe], time: f64) -> f64 {
    if keys.is_empty() {
        return base;
    }

    let sorted = sorted_by_time(keys, |key| key.time);

    if time <= sorted[0].time {
        return sorted[0].value;
    }

    for window in sorted.windows(2) {
        let prev = &window[0];
        let next = &window[1];
        if time <= next.time {
            let span = (next.time - prev.time).max(1e-6);
            let t = ((time - prev.time) / span).clamp(0.0, 1.0);
            return prev.value + (next.value - prev.value) * t;
        }
    }

    sorted.last().map(|k| k.value).unwrap_or(base)
}

pub fn interpolate_masks(
    output_size: XY<u32>,
    frame_time: f64,
    segments: &[MaskSegment],
) -> Vec<PreparedMask> {
    if segments.is_empty() {
        return Vec::new();
    }

    let mut prepared = Vec::new();

    let active = |segment: &MaskSegment| {
        segment.enabled && !(frame_time < segment.start || frame_time > segment.end)
    };
    let presorted = {
        let mut previous: Option<u32> = None;
        let mut sorted = true;
        for segment in segments.iter().filter(|segment| active(segment)) {
            if let Some(previous_track) = previous
                && segment.track < previous_track
            {
                sorted = false;
                break;
            }
            previous = Some(segment.track);
        }
        sorted
    };

    let mut push_segment = |segment: &MaskSegment| {
        let relative_time = (frame_time - segment.start).max(0.0);

        let position =
            interpolate_vector(segment.center, &segment.keyframes.position, relative_time);
        let size = interpolate_vector(segment.size, &segment.keyframes.size, relative_time);
        let sensitive = matches!(segment.mask_type, MaskKind::Sensitive);
        let (mode, opacity, effect_amount) = match segment.mask_type {
            MaskKind::Sensitive => {
                let (mode, effect_amount) = sensitive_effect(segment.pixelation);
                (mode, 1.0, effect_amount)
            }
            MaskKind::Highlight => {
                let mut intensity = interpolate_scalar(
                    segment.opacity,
                    &segment.keyframes.intensity,
                    relative_time,
                );
                let fade_duration = segment.fade_duration.max(0.0);
                if fade_duration > 0.0 {
                    let time_since_start = (frame_time - segment.start).max(0.0);
                    let time_until_end = (segment.end - frame_time).max(0.0);
                    let fade_in = (time_since_start / fade_duration).min(1.0);
                    let fade_out = (time_until_end / fade_duration).min(1.0);
                    intensity *= fade_in * fade_out;
                }
                (MaskRenderMode::Highlight, intensity.clamp(0.0, 1.0), 0.0)
            }
        };

        let clamped_size = XY::new(size.x.clamp(0.01, 2.0), size.y.clamp(0.01, 2.0));

        let min_axis = clamped_size.x.min(clamped_size.y).abs();
        let segment_feather = if sensitive {
            segment.feather.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let feather = (min_axis * 0.5 * segment_feather.max(0.0)).max(0.0001) as f32;
        // A sensitive mask fades out beyond its box, so the whole box is at
        // full strength.
        let drawn_size = if sensitive {
            XY::new(
                clamped_size.x + 2.0 * f64::from(feather),
                clamped_size.y + 2.0 * f64::from(feather),
            )
        } else {
            clamped_size
        };
        let short_side = (clamped_size.x * f64::from(output_size.x))
            .min(clamped_size.y * f64::from(output_size.y));

        prepared.push(PreparedMask {
            track: segment.track,
            center: XY::new(
                position.x.clamp(0.0, 1.0) as f32,
                position.y.clamp(0.0, 1.0) as f32,
            ),
            size: XY::new(
                drawn_size.x.clamp(0.0, 4.0) as f32,
                drawn_size.y.clamp(0.0, 4.0) as f32,
            ),
            feather,
            opacity: opacity as f32,
            effect_size: effect_size(mode, output_size, effect_amount, short_side as f32),
            darkness: segment.darkness.clamp(0.0, 1.0) as f32,
            mode,
            output_size,
        });
    };

    if presorted {
        for segment in segments.iter().filter(|segment| active(segment)) {
            push_segment(segment);
        }
    } else {
        let mut ordered: Vec<_> = segments.iter().filter(|segment| active(segment)).collect();
        ordered.sort_by_key(|segment| segment.track);
        for segment in ordered {
            push_segment(segment);
        }
    }

    prepared
}

fn sensitive_effect(stored_effect: f64) -> (MaskRenderMode, f64) {
    let contract = mask_effect_contract();
    let stored_effect = if stored_effect.is_finite() {
        stored_effect
    } else {
        contract.default_amount
    };
    if stored_effect >= contract.solid_encoding_offset {
        (MaskRenderMode::Solid, 0.0)
    } else if stored_effect >= contract.blur_encoding_offset {
        (
            MaskRenderMode::Blur,
            normalize_effect_amount(stored_effect - contract.blur_encoding_offset),
        )
    } else {
        (
            MaskRenderMode::Pixelate,
            normalize_effect_amount(stored_effect),
        )
    }
}

fn normalize_effect_amount(amount: f64) -> f64 {
    let contract = mask_effect_contract();
    if amount <= 0.0 {
        contract.default_amount
    } else {
        amount.clamp(contract.min_amount, contract.max_amount)
    }
}

fn scaled_effect_size(output_size: XY<u32>, amount: f64) -> f32 {
    let resolution_scale = output_size.y as f32 / MASK_EFFECT_BASE_HEIGHT;
    amount as f32 * resolution_scale
}

/// The effect's size in output pixels: a blur's reach, a pixelation's cell.
fn effect_size(mode: MaskRenderMode, output_size: XY<u32>, amount: f64, short_side: f32) -> f32 {
    let chosen = scaled_effect_size(output_size, amount);
    // A box without a usable size is treated as the whole frame.
    let short_side = if short_side.is_finite() {
        short_side
    } else {
        output_size.x.min(output_size.y) as f32
    };
    match mode {
        MaskRenderMode::Blur => chosen + BLUR_REACH_SIGMAS * BLUR_SIGMA_PER_SHORT_SIDE * short_side,
        MaskRenderMode::Pixelate => chosen + PIXEL_CELL_PER_SHORT_SIDE * short_side,
        MaskRenderMode::Highlight | MaskRenderMode::Solid => chosen,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_segment() -> MaskSegment {
        MaskSegment {
            start: 0.0,
            end: 10.0,
            track: 0,
            enabled: true,
            mask_type: MaskKind::Sensitive,
            center: XY::new(0.5, 0.5),
            size: XY::new(0.25, 0.25),
            feather: 0.1,
            opacity: 1.0,
            pixelation: 18.0,
            darkness: 0.5,
            fade_duration: 0.0,
            keyframes: Default::default(),
        }
    }

    fn old_interpolate_vector(base: XY<f64>, keys: &[MaskVectorKeyframe], time: f64) -> XY<f64> {
        if keys.is_empty() {
            return base;
        }

        let mut sorted = keys.to_vec();
        sorted.sort_by(|a, b| {
            a.time
                .partial_cmp(&b.time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if time <= sorted[0].time {
            return XY::new(sorted[0].x, sorted[0].y);
        }

        for window in sorted.windows(2) {
            let prev = &window[0];
            let next = &window[1];
            if time <= next.time {
                let span = (next.time - prev.time).max(1e-6);
                let t = ((time - prev.time) / span).clamp(0.0, 1.0);
                let x = prev.x + (next.x - prev.x) * t;
                let y = prev.y + (next.y - prev.y) * t;
                return XY::new(x, y);
            }
        }

        let last = sorted.last().unwrap();
        XY::new(last.x, last.y)
    }

    fn old_interpolate_scalar(base: f64, keys: &[MaskScalarKeyframe], time: f64) -> f64 {
        if keys.is_empty() {
            return base;
        }

        let mut sorted = keys.to_vec();
        sorted.sort_by(|a, b| {
            a.time
                .partial_cmp(&b.time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if time <= sorted[0].time {
            return sorted[0].value;
        }

        for window in sorted.windows(2) {
            let prev = &window[0];
            let next = &window[1];
            if time <= next.time {
                let span = (next.time - prev.time).max(1e-6);
                let t = ((time - prev.time) / span).clamp(0.0, 1.0);
                return prev.value + (next.value - prev.value) * t;
            }
        }

        sorted.last().map(|k| k.value).unwrap_or(base)
    }

    fn vector_key(time: f64, x: f64, y: f64) -> MaskVectorKeyframe {
        MaskVectorKeyframe { time, x, y }
    }

    fn scalar_key(time: f64, value: f64) -> MaskScalarKeyframe {
        MaskScalarKeyframe { time, value }
    }

    const QUERY_TIMES: [f64; 13] = [
        f64::NEG_INFINITY,
        -1.0,
        0.0,
        0.25,
        0.5,
        1.0,
        1.5,
        2.0,
        2.5,
        3.0,
        f64::INFINITY,
        f64::NAN,
        -0.0,
    ];

    #[test]
    fn keyframe_order_does_not_change_interpolation() {
        let sorted = vec![
            vector_key(0.0, 0.1, 0.2),
            vector_key(1.0, 0.4, 0.3),
            vector_key(1.0, 0.6, 0.1),
            vector_key(2.5, 0.9, 0.8),
        ];
        let mut unsorted = sorted.clone();
        unsorted.swap(0, 3);
        unsorted.swap(1, 3);
        let vector_cases = [
            sorted.clone(),
            unsorted,
            vec![],
            vec![vector_key(1.0, 0.3, 0.7)],
            vec![
                vector_key(2.0, 0.9, 0.9),
                vector_key(f64::NAN, 0.5, 0.5),
                vector_key(0.0, 0.1, 0.1),
            ],
            vec![
                vector_key(0.0, 0.1, 0.1),
                vector_key(f64::NAN, 0.5, 0.5),
                vector_key(2.0, 0.9, 0.9),
            ],
            vec![
                vector_key(f64::NEG_INFINITY, 0.2, 0.2),
                vector_key(f64::INFINITY, 0.8, 0.8),
            ],
        ];

        let scalar_sorted = vec![
            scalar_key(0.5, 0.2),
            scalar_key(1.0, 0.4),
            scalar_key(1.0, 0.7),
            scalar_key(2.0, 0.9),
        ];
        let scalar_cases = [
            scalar_sorted.iter().rev().cloned().collect::<Vec<_>>(),
            scalar_sorted,
            vec![],
            vec![scalar_key(1.0, 0.6)],
            vec![
                scalar_key(1.0, 0.6),
                scalar_key(f64::NAN, 0.1),
                scalar_key(0.0, 0.3),
            ],
            vec![
                scalar_key(0.0, 0.3),
                scalar_key(f64::NAN, 0.1),
                scalar_key(1.0, 0.6),
            ],
        ];

        let base = XY::new(0.5, 0.5);
        for time in QUERY_TIMES {
            for keys in &vector_cases {
                let expected = old_interpolate_vector(base, keys, time);
                let actual = interpolate_vector(base, keys, time);
                assert_eq!(
                    (actual.x.to_bits(), actual.y.to_bits()),
                    (expected.x.to_bits(), expected.y.to_bits()),
                    "time {time} keys {keys:?}"
                );
            }
            for keys in &scalar_cases {
                assert_eq!(
                    interpolate_scalar(0.3, keys, time).to_bits(),
                    old_interpolate_scalar(0.3, keys, time).to_bits(),
                    "time {time} keys {keys:?}"
                );
            }
        }
    }

    #[test]
    fn only_out_of_order_or_non_finite_keyframes_are_cloned() {
        let time = |key: &MaskVectorKeyframe| key.time;
        let in_order = [
            vector_key(0.0, 0.0, 0.0),
            vector_key(1.0, 1.0, 1.0),
            vector_key(1.0, 0.5, 0.5),
            vector_key(2.0, 0.2, 0.2),
        ];
        assert!(matches!(sorted_by_time(&in_order, time), Cow::Borrowed(_)));
        assert!(matches!(
            sorted_by_time(&in_order[..1], time),
            Cow::Borrowed(_)
        ));
        assert!(matches!(sorted_by_time(&[], time), Cow::Borrowed(_)));

        let out_of_order = [vector_key(1.0, 0.0, 0.0), vector_key(0.0, 1.0, 1.0)];
        assert!(matches!(sorted_by_time(&out_of_order, time), Cow::Owned(_)));

        let with_nan = [
            vector_key(0.0, 0.0, 0.0),
            vector_key(f64::NAN, 0.5, 0.5),
            vector_key(2.0, 1.0, 1.0),
        ];
        assert!(matches!(sorted_by_time(&with_nan, time), Cow::Owned(_)));
    }

    #[test]
    fn mask_layers_follow_lane_order_with_stable_ties() {
        let mut front = sample_segment();
        front.track = 2;
        front.center.x = 0.75;
        let mut back = front.clone();
        back.track = 0;
        back.center.x = 0.25;
        let mut later_front = front.clone();
        later_front.center.x = 0.5;
        let masks = interpolate_masks(XY::new(1920, 1080), 1.0, &[front, back, later_front]);
        assert_eq!(masks.len(), 3);
        assert_eq!(
            masks.iter().map(|mask| mask.track).collect::<Vec<_>>(),
            [0, 2, 2]
        );
        assert!(masks[0].center.x < masks[2].center.x);
        assert!(masks[2].center.x < masks[1].center.x);
    }

    #[test]
    fn active_masks_preserve_order_and_include_time_boundaries() {
        let mut first = sample_segment();
        first.track = 2;
        first.center.x = 0.25;
        let mut inactive = first.clone();
        inactive.start = 20.0;
        inactive.end = 30.0;
        inactive.track = 0;
        let mut last = first.clone();
        last.center.x = 0.75;
        let mut disabled = first.clone();
        disabled.enabled = false;
        disabled.track = 0;
        let segments = [first, inactive, last, disabled];

        for time in [0.0, 5.0, 10.0] {
            let masks = interpolate_masks(XY::new(1920, 1080), time, &segments);
            assert_eq!(masks.len(), 2);
            assert_eq!(masks[0].center.x, 0.25);
            assert_eq!(masks[1].center.x, 0.75);
        }
        for time in [-1.0, 15.0, 31.0] {
            assert!(interpolate_masks(XY::new(1920, 1080), time, &segments).is_empty());
        }
    }

    #[test]
    fn mask_time_filter_preserves_nonfinite_comparison_behavior() {
        let mut segment = sample_segment();
        segment.start = f64::NAN;
        let masks = interpolate_masks(XY::new(1920, 1080), 5.0, std::slice::from_ref(&segment));
        assert_eq!(masks.len(), 1);
        assert!(interpolate_masks(XY::new(1920, 1080), 11.0, &[segment]).is_empty());

        let mut disabled = sample_segment();
        disabled.enabled = false;
        let segments = [sample_segment(), disabled];
        assert_eq!(
            interpolate_masks(XY::new(1920, 1080), f64::NAN, &segments).len(),
            1
        );
        for time in [f64::NEG_INFINITY, f64::INFINITY] {
            assert!(interpolate_masks(XY::new(1920, 1080), time, &segments).is_empty());
        }
    }

    #[test]
    fn sensitive_mask_effect_scales_with_output_height() {
        let segment = sample_segment();
        let smaller = interpolate_masks(XY::new(872, 720), 1.0, std::slice::from_ref(&segment));
        let low = interpolate_masks(XY::new(1308, 1080), 1.0, std::slice::from_ref(&segment));
        let high = interpolate_masks(XY::new(2616, 2160), 1.0, &[segment]);

        assert_eq!(smaller.len(), 1);
        assert_eq!(low.len(), 1);
        assert_eq!(high.len(), 1);
        assert_eq!(
            smaller[0].effect_size,
            12.0 + PIXEL_CELL_PER_SHORT_SIDE * 180.0
        );
        assert_eq!(low[0].effect_size, 18.0 + PIXEL_CELL_PER_SHORT_SIDE * 270.0);
        assert_eq!(
            high[0].effect_size,
            36.0 + PIXEL_CELL_PER_SHORT_SIDE * 540.0
        );
    }

    #[test]
    fn sensitive_mask_effect_grows_with_its_box() {
        let output = XY::new(1920, 1080);
        for stored_effect in [4.0, 80.0, 1004.0, 1080.0] {
            let mut small = sample_segment();
            small.pixelation = stored_effect;
            small.size = XY::new(0.3, 0.05);
            let mut large = small.clone();
            large.size = XY::new(0.3, 0.2);
            let mut wide = small.clone();
            wide.size = XY::new(0.9, 0.05);

            let small = &interpolate_masks(output, 1.0, &[small])[0];
            let large = &interpolate_masks(output, 1.0, &[large])[0];
            let wide = &interpolate_masks(output, 1.0, &[wide])[0];

            let chosen = scaled_effect_size(output, sensitive_effect(stored_effect).1);
            let per_side = match small.mode {
                MaskRenderMode::Blur => BLUR_REACH_SIGMAS * BLUR_SIGMA_PER_SHORT_SIDE,
                _ => PIXEL_CELL_PER_SHORT_SIDE,
            };
            assert_eq!(small.effect_size, chosen + per_side * 54.0);
            assert_eq!(large.effect_size, chosen + per_side * 216.0);
            assert_eq!(wide.effect_size, small.effect_size);
        }
    }

    #[test]
    fn a_pixelation_cell_spans_more_than_half_the_shorter_side() {
        let output = XY::new(1920, 1080);
        for stored_effect in [4.0, 16.0, 80.0] {
            for size in [
                XY::new(0.3, 0.05),
                XY::new(0.05, 0.3),
                XY::new(0.35, 0.35),
                XY::new(1.0, 1.0),
            ] {
                let mut segment = sample_segment();
                segment.pixelation = stored_effect;
                segment.size = size;
                let mask = &interpolate_masks(output, 1.0, &[segment])[0];
                let short = (size.x * 1920.0).min(size.y * 1080.0) as f32;
                assert!(
                    mask.effect_size * 2.0 > short,
                    "amount {stored_effect} size {size:?}"
                );
            }
        }
    }

    #[test]
    fn sensitive_mask_effect_follows_a_keyframed_size() {
        let mut segment = sample_segment();
        segment.size = XY::new(0.3, 0.05);
        segment.keyframes.size = vec![vector_key(0.0, 0.3, 0.05), vector_key(2.0, 0.3, 0.25)];

        let sizes = [0.0, 1.0, 2.0].map(|time| {
            interpolate_masks(XY::new(1920, 1080), time, std::slice::from_ref(&segment))[0]
                .effect_size
        });

        assert_eq!(sizes[0], 18.0 + PIXEL_CELL_PER_SHORT_SIDE * 54.0);
        assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2]);
        assert_eq!(sizes[2], 18.0 + PIXEL_CELL_PER_SHORT_SIDE * 270.0);
    }

    #[test]
    fn sensitive_mask_is_at_full_strength_across_its_box() {
        let mut segment = sample_segment();
        segment.size = XY::new(0.4, 0.2);
        segment.feather = 0.1;
        let sensitive = interpolate_masks(XY::new(1920, 1080), 1.0, std::slice::from_ref(&segment));
        assert_eq!(sensitive[0].feather, 0.01);
        assert_eq!(sensitive[0].size, XY::new(0.42, 0.22));

        segment.mask_type = MaskKind::Highlight;
        let highlight = interpolate_masks(XY::new(1920, 1080), 1.0, &[segment]);
        assert_eq!(highlight[0].size, XY::new(0.4, 0.2));
        assert_eq!(highlight[0].effect_size, 0.0);
    }

    #[test]
    fn solid_mask_has_no_amount() {
        for stored_effect in [2000.0, 2016.0, 2080.0, 1.0e9] {
            let mut segment = sample_segment();
            segment.pixelation = stored_effect;
            let masks = interpolate_masks(XY::new(1920, 1080), 1.0, &[segment]);
            assert_eq!(masks[0].mode, MaskRenderMode::Solid);
            assert_eq!(masks[0].effect_size, 0.0);
            assert_eq!(masks[0].opacity, 1.0);
        }
    }

    #[test]
    fn sensitive_mask_never_blends_with_source_content() {
        let mut segment = sample_segment();
        segment.opacity = 0.01;
        segment.keyframes.intensity.push(MaskScalarKeyframe {
            time: 1.0,
            value: 0.01,
        });

        let masks = interpolate_masks(XY::new(1920, 1080), 1.0, &[segment]);

        assert_eq!(masks[0].opacity, 1.0);
        assert_eq!(masks[0].mode, MaskRenderMode::Pixelate);
    }

    #[test]
    fn persisted_effect_encoding_matches_the_desktop_contract() {
        for (stored_effect, expected_mode, expected_amount) in [
            (18.0, MaskRenderMode::Pixelate, 18.0),
            (1001.0, MaskRenderMode::Blur, 4.0),
            (1024.0, MaskRenderMode::Blur, 24.0),
            (1080.0, MaskRenderMode::Blur, 80.0),
            (1999.0, MaskRenderMode::Blur, 80.0),
        ] {
            let mut segment = sample_segment();
            segment.pixelation = stored_effect;

            let masks = interpolate_masks(XY::new(1920, 1080), 1.0, &[segment]);

            assert_eq!(masks[0].mode, expected_mode);
            assert_eq!(
                masks[0].effect_size,
                effect_size(expected_mode, XY::new(1920, 1080), expected_amount, 270.0)
            );
            assert_eq!(masks[0].opacity, 1.0);
        }
    }

    #[test]
    fn missing_legacy_pixelation_uses_a_visible_safe_default() {
        let mut segment = sample_segment();
        segment.pixelation = 0.0;

        let masks = interpolate_masks(XY::new(1920, 1080), 1.0, &[segment]);

        assert_eq!(masks[0].mode, MaskRenderMode::Pixelate);
        assert_eq!(
            masks[0].effect_size,
            16.0 + PIXEL_CELL_PER_SHORT_SIDE * 270.0
        );
    }
}
