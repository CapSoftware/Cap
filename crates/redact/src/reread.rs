//! Lines read again from a 2x upscale of their pixels, made by Enhance's
//! screen-text network (the shipped weights, run on the CPU), when a read is
//! worth a second look: its line's reads disagree on what it shows, or it
//! shows an address sign without an email being found. The second read
//! decides: it can add a finding the first read missed and drop a weak one it
//! does not see, but never drops a finding of a sure first read.

use std::{collections::HashSet, sync::LazyLock};

use cap_project::RedactCategory;
use regex::Regex;

use crate::{
    classify::{Finding, classify_line, classify_line_with_alternatives},
    image::{Rect, RgbImage},
    model::Recognized,
};

const CHANNELS: usize = 8;
const LAYERS: usize = 5;
const SUBPIXELS: usize = 4;
const WEIGHTS: &[u8] = include_bytes!("../../rendering/src/models/screen-upscale.bin");
/// Enhance's tile, and the source range at or below which a tile keeps the
/// plain bilinear result.
const TILE: [usize; 2] = [16, 8];
const FLAT_RANGE: f32 = 4.0 / 255.0;
/// Source pixels kept around a line, so the network sees the line's
/// surroundings as it would in the frame.
const HALO: f32 = LAYERS as f32 + 1.0;

/// Read confidence, in thousandths, from which a read is sure.
const SURE: f32 = 850.0;

fn sure(confidence: f32) -> bool {
    confidence * 1000.0 >= SURE
}

/// Categories whose disagreement over a line's reads calls for a second read.
const DISAGREE: [RedactCategory; 4] = [
    RedactCategory::Email,
    RedactCategory::Phone,
    RedactCategory::Card,
    RedactCategory::Ip,
];

static DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[a-z0-9_%+\-]\.(?:com|org|net|io|co|dev|app|ai|edu|gov|me|us|uk|de|fr|ca|au|info|biz)\b",
    )
    .expect("domain pattern")
});

/// Whether a fresh read is read again: `own`, its findings, disagree with the
/// categories its line was found to show before (`earlier`), or it shows an
/// '@' (read or runner-up) or a domain and no email was found in it.
pub fn worth_rereading(
    read: &Recognized,
    own: &[Finding],
    earlier: Option<&HashSet<RedactCategory>>,
) -> bool {
    if let Some(earlier) = earlier {
        let now = own
            .iter()
            .map(|f| f.category)
            .filter(|c| DISAGREE.contains(c))
            .collect::<HashSet<_>>();
        let before = earlier
            .iter()
            .copied()
            .filter(|c| DISAGREE.contains(c))
            .collect::<HashSet<_>>();
        if !now.is_empty() && !before.is_empty() && now != before {
            return true;
        }
    }
    if own.iter().any(|f| f.category == RedactCategory::Email) {
        return false;
    }
    let at = read.text.contains('@')
        || read
            .alternatives
            .iter()
            .any(|a| a.options.iter().any(|(c, p)| *c == '@' && *p >= 0.05));
    at || DOMAIN.is_match(&read.text)
}

/// The region of `rgb` a line's re-read uses: the line with a halo, in whole
/// pixels inside the frame.
pub fn crop_rect(rgb: &RgbImage, line: Rect) -> Rect {
    let r = line.expand(HALO, HALO).clamp_to(rgb.width, rgb.height);
    let (x0, y0) = (r.x.floor(), r.y.floor());
    Rect::new(x0, y0, r.right().ceil() - x0, r.bottom().ceil() - y0)
}

/// The line's crop upscaled 2x by Enhance, and the line's box in it.
pub fn upscaled_crop(rgb: &RgbImage, line: Rect) -> Option<(RgbImage, Rect)> {
    let crop = crop_rect(rgb, line);
    let (x0, y0) = (crop.x as usize, crop.y as usize);
    let (w, h) = (crop.w as usize, crop.h as usize);
    if w < 2 || h < 2 {
        return None;
    }
    let stride = rgb.width as usize * 3;
    let mut pixels = Vec::with_capacity(w * h * 3);
    for y in y0..y0 + h {
        pixels.extend_from_slice(&rgb.data[y * stride + x0 * 3..y * stride + (x0 + w) * 3]);
    }
    let mut image = RgbImage::new(2 * w as u32, 2 * h as u32);
    image.data = upscale(&pixels, w, h);
    let inside = Rect::new(
        2.0 * (line.x - crop.x),
        2.0 * (line.y - crop.y),
        2.0 * line.w,
        2.0 * line.h,
    );
    Some((image, inside))
}

/// A re-read of an upscaled crop, with its spans back in frame pixels.
pub fn to_frame(mut again: Recognized, crop: Rect) -> Recognized {
    for span in &mut again.spans {
        *span = (span.0 / 2.0 + crop.x, span.1 / 2.0 + crop.x);
    }
    again
}

/// What the re-read decides for a read's findings.
#[derive(Debug, PartialEq, Eq)]
pub struct Decision {
    pub own: Vec<Finding>,
    pub added: usize,
    pub vetoed: usize,
}

/// `read` (spans in frame pixels) with findings `own`, read `again` from the
/// upscale (spans in frame pixels). A sure re-read keeps every finding it
/// also sees, drops a weak one it does not (one only the runner-up reading
/// makes, or any of an unsure read), never drops one a sure first read makes
/// from its own characters, and adds what it finds that the first read
/// missed, on the first read's characters under it.
pub fn decide(read: &Recognized, own: Vec<Finding>, again: &Recognized) -> Decision {
    if !sure(again.confidence) || again.spans.len() != again.text.chars().count() {
        return Decision {
            own,
            added: 0,
            vetoed: 0,
        };
    }
    let clean = if sure(read.confidence) {
        classify_line(&read.text)
    } else {
        Vec::new()
    };
    let x_of = |spans: &[(f32, f32)], f: &Finding| {
        let end = f.end.min(spans.len());
        (end > f.start).then(|| (spans[f.start].0, spans[end - 1].1))
    };
    let overlaps = |a: (f32, f32), b: (f32, f32)| a.0 < b.1 && b.0 < a.1;
    let seen = classify_line_with_alternatives(&again.text, &again.alternatives)
        .iter()
        .filter_map(|f| x_of(&again.spans, f).map(|x| (f.category, x)))
        .collect::<Vec<_>>();
    let mut kept = Vec::with_capacity(own.len());
    let mut vetoed = 0;
    for f in own {
        let protected = clean
            .iter()
            .any(|c| c.category == f.category && c.start <= f.start && c.end >= f.end);
        let confirmed = x_of(&read.spans, &f)
            .is_none_or(|x| seen.iter().any(|&(c, y)| c == f.category && overlaps(x, y)));
        if protected || confirmed {
            kept.push(f);
        } else {
            vetoed += 1;
        }
    }
    let mut added = 0;
    for &(category, (a, b)) in &seen {
        let covered = kept.iter().any(|f| {
            f.category == category && x_of(&read.spans, f).is_some_and(|x| overlaps(x, (a, b)))
        });
        if covered {
            continue;
        }
        let under = read
            .spans
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                let mid = (s.0 + s.1) / 2.0;
                mid >= a && mid <= b
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if let (Some(&start), Some(&last)) = (under.first(), under.last()) {
            kept.push(Finding {
                category,
                start,
                end: last + 1,
            });
            added += 1;
        }
    }
    Decision {
        own: kept,
        added,
        vetoed,
    }
}

struct Net {
    /// Per layer: weights as `[tap][input][output]`, bias, inputs.
    convs: Vec<(Vec<f32>, Vec<f32>, usize)>,
    /// `[subpixel][layer][positive, negative][channel]`.
    readout: Vec<f32>,
    readout_bias: [f32; SUBPIXELS],
}

static NET: LazyLock<Net> = LazyLock::new(|| {
    let all = WEIGHTS
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect::<Vec<_>>();
    let mut cursor = 0;
    let mut take = |count: usize| {
        let slice = all[cursor..cursor + count].to_vec();
        cursor += count;
        slice
    };
    let mut convs = Vec::with_capacity(LAYERS);
    for layer in 0..LAYERS {
        let inputs = if layer == 0 { 3 } else { 2 * CHANNELS };
        let weights = take(CHANNELS * inputs * 9);
        let bias = take(CHANNELS);
        let mut packed = vec![0.0; 9 * inputs * CHANNELS];
        for output in 0..CHANNELS {
            for input in 0..inputs {
                for tap in 0..9 {
                    packed[(tap * inputs + input) * CHANNELS + output] =
                        weights[(output * inputs + input) * 9 + tap];
                }
            }
        }
        convs.push((packed, bias, inputs));
    }
    let readout = take(SUBPIXELS * LAYERS * 2 * CHANNELS);
    let bias = take(SUBPIXELS);
    assert_eq!(cursor, all.len(), "screen upscale weights");
    Net {
        convs,
        readout,
        readout_bias: [bias[0], bias[1], bias[2], bias[3]],
    }
});

/// A 3x3 convolution with zero padding, `inputs` channels in, eight out.
fn conv(
    input: &[f32],
    inputs: usize,
    w: usize,
    h: usize,
    weights: &[f32],
    bias: &[f32],
) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h * CHANNELS];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; CHANNELS];
            acc.copy_from_slice(bias);
            for tap in 0..9 {
                let sx = x as isize + (tap % 3) as isize - 1;
                let sy = y as isize + (tap / 3) as isize - 1;
                if sx < 0 || sy < 0 || sx >= w as isize || sy >= h as isize {
                    continue;
                }
                let at = (sy as usize * w + sx as usize) * inputs;
                let source = &input[at..at + inputs];
                let tap_weights = &weights[tap * inputs * CHANNELS..(tap + 1) * inputs * CHANNELS];
                for (value, row) in source.iter().zip(tap_weights.chunks_exact(CHANNELS)) {
                    if *value == 0.0 {
                        continue;
                    }
                    for (sum, weight) in acc.iter_mut().zip(row) {
                        *sum += weight * value;
                    }
                }
            }
            out[(y * w + x) * CHANNELS..(y * w + x + 1) * CHANNELS].copy_from_slice(&acc);
        }
    }
    out
}

/// Each layer's output read as (max(x, 0), max(-x, 0)): sixteen channels.
fn split_signs(features: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(features.len() * 2);
    for texel in features.chunks_exact(CHANNELS) {
        out.extend(texel.iter().map(|v| v.max(0.0)));
        out.extend(texel.iter().map(|v| (-v).max(0.0)));
    }
    out
}

/// Enhance's 2x upscale of packed RGB `w` x `h`: the network's residual per
/// output sub-pixel on a bilinear 2x upscale, clamped to the four source
/// texels it reads; tiles whose source (with the network's reach) is flat
/// keep the bilinear result. Packed RGB, `2w` x `2h`.
pub fn upscale(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let net = &*NET;
    let image = rgb
        .chunks_exact(3)
        .flat_map(|p| p.iter().map(|&v| f32::from(v) / 255.0))
        .collect::<Vec<_>>();
    let reach = LAYERS as isize;
    let tiles = [w.div_ceil(TILE[0]), h.div_ceil(TILE[1])];
    let mut flat = vec![false; tiles[0] * tiles[1]];
    for ty in 0..tiles[1] {
        for tx in 0..tiles[0] {
            let mut lo = [1.0f32; 3];
            let mut hi = [0.0f32; 3];
            let (x0, y0) = (
                (tx * TILE[0]) as isize - reach,
                (ty * TILE[1]) as isize - reach,
            );
            for y in y0..y0 + TILE[1] as isize + 2 * reach {
                for x in x0..x0 + TILE[0] as isize + 2 * reach {
                    let at = (y.clamp(0, h as isize - 1) as usize * w
                        + x.clamp(0, w as isize - 1) as usize)
                        * 3;
                    for c in 0..3 {
                        lo[c] = lo[c].min(image[at + c]);
                        hi[c] = hi[c].max(image[at + c]);
                    }
                }
            }
            flat[ty * tiles[0] + tx] = (0..3).all(|c| hi[c] - lo[c] <= FLAT_RANGE);
        }
    }
    let mut layers = Vec::with_capacity(LAYERS);
    let (weights, bias, inputs) = &net.convs[0];
    layers.push(split_signs(&conv(&image, *inputs, w, h, weights, bias)));
    for (weights, bias, inputs) in &net.convs[1..] {
        let next = split_signs(&conv(
            layers.last().expect("layer"),
            *inputs,
            w,
            h,
            weights,
            bias,
        ));
        layers.push(next);
    }
    let at = |x: isize, y: isize| {
        (y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize) * 3
    };
    let mut out = vec![0u8; w * h * 12];
    for y in 0..h {
        for x in 0..w {
            let texel = y * w + x;
            let is_flat = flat[(y / TILE[1]) * tiles[0] + x / TILE[0]];
            for s in 0..SUBPIXELS {
                let mut r = 0.0;
                if !is_flat {
                    r = net.readout_bias[s];
                    for (layer, features) in layers.iter().enumerate() {
                        let weights = &net.readout[(s * LAYERS + layer) * 2 * CHANNELS
                            ..(s * LAYERS + layer + 1) * 2 * CHANNELS];
                        let values = &features[texel * 2 * CHANNELS..(texel + 1) * 2 * CHANNELS];
                        r += weights.iter().zip(values).map(|(a, b)| a * b).sum::<f32>();
                    }
                }
                let (dx, dy) = ((s & 1) as isize * 2 - 1, (s >> 1) as isize * 2 - 1);
                let (xi, yi) = (x as isize, y as isize);
                let taps = [
                    at(xi, yi),
                    at(xi + dx, yi),
                    at(xi, yi + dy),
                    at(xi + dx, yi + dy),
                ];
                let (ox, oy) = (2 * x + (s & 1), 2 * y + (s >> 1));
                let first = (oy * 2 * w + ox) * 3;
                for c in 0..3 {
                    let values = taps.map(|t| image[t + c]);
                    let base =
                        0.5625 * values[0] + 0.1875 * (values[1] + values[2]) + 0.0625 * values[3];
                    let lo = values.iter().copied().fold(1.0f32, f32::min);
                    let hi = values.iter().copied().fold(0.0f32, f32::max);
                    out[first + c] = ((base + r).clamp(lo, hi) * 255.0).round() as u8;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recognized(text: &str, x0: f32, char_w: f32, confidence: f32) -> Recognized {
        Recognized {
            text: text.into(),
            spans: (0..text.chars().count())
                .map(|i| (x0 + i as f32 * char_w, x0 + (i + 1) as f32 * char_w))
                .collect(),
            confidence,
            alternatives: Vec::new(),
        }
    }

    #[test]
    fn a_flat_crop_upscales_to_the_same_colour() {
        let pixels = [40u8, 44, 52].repeat(30 * 12);
        let out = upscale(&pixels, 30, 12);
        assert_eq!(out.len(), 60 * 24 * 3);
        assert!(out.chunks_exact(3).all(|p| p == [40, 44, 52]));
    }

    #[test]
    fn an_upscaled_edge_stays_within_its_source_range() {
        let pixels = (0..24 * 10)
            .flat_map(|i| {
                if i % 24 < 12 {
                    [20u8, 20, 20]
                } else {
                    [230, 230, 230]
                }
            })
            .collect::<Vec<_>>();
        let out = upscale(&pixels, 24, 10);
        assert!(
            out.chunks_exact(3)
                .all(|p| p.iter().all(|&v| (20..=230).contains(&v)))
        );
        assert!(out.chunks_exact(3).any(|p| p[0] == 20));
        assert!(out.chunks_exact(3).any(|p| p[0] == 230));
    }

    #[test]
    fn a_sure_reread_drops_a_weak_finding_but_never_a_clean_one() {
        // A clean phone number read sure, plus a weak IP finding on another
        // span that the re-read does not see: the IP goes, the phone stays
        // even though the re-read misreads it.
        let read = recognized("call 415-555-0132 at 10.1", 0.0, 10.0, 0.95);
        let own = vec![
            Finding {
                category: RedactCategory::Phone,
                start: 5,
                end: 17,
            },
            Finding {
                category: RedactCategory::Ip,
                start: 21,
                end: 25,
            },
        ];
        let again = recognized("call me back at home today", 0.0, 10.0, 0.97);
        let decision = decide(&read, own, &again);
        assert_eq!(decision.vetoed, 1);
        assert!(decision.own.contains(&Finding {
            category: RedactCategory::Phone,
            start: 5,
            end: 17,
        }));
        assert!(
            !decision
                .own
                .iter()
                .any(|f| f.category == RedactCategory::Ip)
        );
    }

    #[test]
    fn a_sure_reread_adds_what_the_first_read_missed() {
        let read = recognized("mail jane.doe©example.com", 0.0, 10.0, 0.9);
        let again = recognized("mail jane.doe@example.com", 0.0, 10.0, 0.96);
        let decision = decide(&read, Vec::new(), &again);
        assert!(decision.added >= 1);
        assert!(decision.own.contains(&Finding {
            category: RedactCategory::Email,
            start: 5,
            end: 25,
        }));
    }

    #[test]
    fn an_unsure_reread_changes_nothing() {
        let read = recognized("mail jane.doe©example.com", 0.0, 10.0, 0.9);
        let again = recognized("mail jane.doe@example.com", 0.0, 10.0, 0.5);
        let decision = decide(&read, Vec::new(), &again);
        assert_eq!(decision.added, 0);
        assert!(decision.own.is_empty());
    }

    #[test]
    fn reads_worth_a_second_look() {
        let sure = recognized("jane.doe@example.com", 0.0, 10.0, 0.95);
        assert!(worth_rereading(&sure, &[], None));
        let email = classify_line(&sure.text);
        assert!(!worth_rereading(&sure, &email, None));
        let earlier = HashSet::from([RedactCategory::Ip]);
        let phone_read = recognized("415-555-0132", 0.0, 10.0, 0.95);
        let phone = classify_line(&phone_read.text);
        assert!(worth_rereading(&phone_read, &phone, Some(&earlier)));
        assert!(!worth_rereading(&phone_read, &phone, None));
        let unsure = recognized("415-555-0132", 0.0, 10.0, 0.5);
        assert!(!worth_rereading(
            &unsure,
            &classify_line(&unsure.text),
            None
        ));
        assert!(!worth_rereading(
            &recognized("Settings", 0.0, 10.0, 0.99),
            &[],
            None
        ));
    }
}
