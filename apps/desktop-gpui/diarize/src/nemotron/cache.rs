//! Arrival-Order Speaker Cache and FIFO queue of Nemotron 3 Diarization
//! (port of transformers' `Nemotron3DiarizationSpeakerCache`, batch size 1).
//!
//! Every chunk attends to the cached encoder frames before it. When the FIFO
//! overflows its oldest frames move to the speaker cache; when that is full
//! it keeps, per speaker, the frames that speak most clearly for that
//! speaker. Ties in the selection go to the earliest frame.

pub const HIDDEN: usize = 512;
pub const SPEAKERS: usize = 8;
pub const SUB: usize = 8;
pub const CACHE: usize = 264;
const SILENCE_FRAMES: usize = 1;
const SCORE_THRESHOLD: f32 = 0.25;
const LATEST_BOOST: f32 = 0.05;
const BUDGET: usize = CACHE / SPEAKERS - SILENCE_FRAMES;
const LN_HALF: f32 = -std::f32::consts::LN_2;

fn floor_rate(rate: f64) -> usize {
    (BUDGET as f64 * rate).floor() as usize
}

#[derive(Clone, Debug)]
pub struct SpeakerCache {
    fifo_length: usize,
    update_period: usize,
    /// Cache frames followed by FIFO frames, `HIDDEN` values each.
    frames: Vec<f32>,
    n_cache: usize,
    /// Speaker probabilities of the cached frames, `SPEAKERS` each.
    probs: Vec<f32>,
    compressed: bool,
}

impl SpeakerCache {
    /// The offline preset Cap uses: a 40-frame FIFO moved 300 frames at a time.
    pub fn offline() -> Self {
        Self::new(40, 300)
    }

    pub fn new(fifo_length: usize, update_period: usize) -> Self {
        Self {
            fifo_length,
            update_period,
            frames: Vec::new(),
            n_cache: 0,
            probs: Vec::new(),
            compressed: false,
        }
    }

    pub fn frames(&self) -> usize {
        self.frames.len() / HIDDEN
    }

    /// The frames the next chunk attends to: cache then FIFO.
    pub fn embeds(&self) -> &[f32] {
        &self.frames
    }

    /// Pushes a processed chunk.
    ///
    /// `chunk_embeds`: the chunk's encoder frames including look-ahead;
    /// `logits`: the step's speaker logits at the spectrogram rate (`SUB`
    /// per encoder frame, cached frames then chunk); `mask`: valid encoder
    /// frames of the step; `n_chunk`: chunk frames that join the FIFO.
    pub fn update(
        &mut self,
        chunk_embeds: &[f32],
        logits: &[f32],
        silence: &[f32],
        n_chunk: usize,
        mask: &[i64],
    ) {
        let n_cache = self.n_cache;
        let n_cached = self.frames.len() / HIDDEN;
        let n_fifo = n_cached - n_cache;
        self.frames
            .extend_from_slice(&chunk_embeds[..n_chunk * HIDDEN]);
        let n = n_fifo + n_chunk;
        let popped = if n <= self.fifo_length {
            0
        } else {
            self.update_period.max(n - self.fifo_length).min(n)
        };
        if popped == 0 {
            return;
        }
        let mut pooled = Vec::with_capacity(n * SPEAKERS);
        pooled_probs(logits, mask, n_cache, n, &mut pooled);
        let mut cache_probs = if self.compressed {
            self.probs.clone()
        } else {
            let mut stored = Vec::with_capacity(n_cache * SPEAKERS);
            pooled_probs(logits, mask, 0, n_cache, &mut stored);
            stored
        };
        cache_probs.extend_from_slice(&pooled[..popped * SPEAKERS]);
        let cache_frames = n_cache + popped;
        if cache_frames > CACHE {
            let (e, p) = compress(&self.frames[..cache_frames * HIDDEN], &cache_probs, silence);
            let e_len = e.len();
            let tail_start = cache_frames * HIDDEN;
            let tail_len = self.frames.len() - tail_start;
            self.frames
                .copy_within(tail_start..tail_start + tail_len, e_len);
            self.frames[..e_len].copy_from_slice(&e);
            self.frames.truncate(e_len + tail_len);
            self.n_cache = e_len / HIDDEN;
            self.probs = p;
            self.compressed = true;
        } else {
            self.n_cache = cache_frames;
            self.probs = cache_probs;
        }
    }
}

fn pooled_probs(logits: &[f32], mask: &[i64], first: usize, count: usize, out: &mut Vec<f32>) {
    for e in first..first + count {
        let m = mask[e] as f32;
        for s in 0..SPEAKERS {
            let mut acc = 0f32;
            for k in 0..SUB {
                let l = logits[(e * SUB + k) * SPEAKERS + s];
                acc += 1.0 / (1.0 + (-l).exp());
            }
            out.push(acc / SUB as f32 * m);
        }
    }
}

fn scores(probs: &[f32], n: usize) -> Vec<f32> {
    let min_positive = floor_rate(0.5);
    let mut s = vec![f32::NEG_INFINITY; n * SPEAKERS];
    for f in 0..n {
        let row = &probs[f * SPEAKERS..(f + 1) * SPEAKERS];
        let mut lc = [0f32; SPEAKERS];
        let mut lc_sum = 0f32;
        for (k, &p) in row.iter().enumerate() {
            let v = (1.0 - p).max(SCORE_THRESHOLD).ln();
            lc[k] = v;
            lc_sum += v;
        }
        for k in 0..SPEAKERS {
            let p = row[k];
            if p > 0.5 {
                let lp = p.max(SCORE_THRESHOLD).ln();
                s[f * SPEAKERS + k] = lp - lc[k] + lc_sum - LN_HALF;
            }
        }
    }
    for k in 0..SPEAKERS {
        let positive = (0..n).filter(|&f| s[f * SPEAKERS + k] > 0.0).count();
        if positive >= min_positive {
            for f in 0..n {
                let v = &mut s[f * SPEAKERS + k];
                // speech frames with a non-positive score are dropped once the speaker has enough clear frames
                if probs[f * SPEAKERS + k] > 0.5 && *v <= 0.0 {
                    *v = f32::NEG_INFINITY;
                }
            }
        }
    }
    s
}

fn sort_key(v: f32) -> f32 {
    if v.is_nan() {
        f32::NEG_INFINITY
    } else if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn compare(values: &[f32], a: usize, b: usize) -> std::cmp::Ordering {
    sort_key(values[b])
        .total_cmp(&sort_key(values[a]))
        .then(a.cmp(&b))
}

/// Indices of the `k` largest values (ties: lowest index first).
fn top_k(values: &[f32], k: usize) -> Vec<usize> {
    let k = k.min(values.len());
    let mut idx: Vec<usize> = (0..values.len()).collect();
    if k == 0 {
        idx.clear();
        return idx;
    }
    // Normalise NaN to NEG_INFINITY and -0.0 to +0.0 so the comparator defines
    // a strict total order for Rust's driftsort without changing non-NaN ties.
    if k < idx.len() {
        idx.select_nth_unstable_by(k - 1, |&a, &b| compare(values, a, b));
        idx.truncate(k);
    }
    idx.sort_by(|&a, &b| compare(values, a, b));
    idx
}

fn boost(scores: &mut [f32], n: usize, k: usize, amount: f32) {
    let mut column = vec![0f32; n];
    for s in 0..SPEAKERS {
        for (f, v) in column.iter_mut().enumerate() {
            *v = scores[f * SPEAKERS + s];
        }
        for f in top_k(&column, k.min(n)) {
            scores[f * SPEAKERS + s] += amount;
        }
    }
}

fn compress(embeds: &[f32], probs: &[f32], silence: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let n = probs.len() / SPEAKERS;
    let mut s = scores(probs, n);
    for f in CACHE..n {
        for k in 0..SPEAKERS {
            s[f * SPEAKERS + k] += LATEST_BOOST;
        }
    }
    boost(&mut s, n, floor_rate(0.75), -2.0 * LN_HALF);
    boost(&mut s, n, floor_rate(1.5), -LN_HALF);
    // one silence slot per speaker, always kept
    let scored = n + SILENCE_FRAMES;
    let mut flat = Vec::with_capacity(scored * SPEAKERS);
    for k in 0..SPEAKERS {
        for f in 0..scored {
            flat.push(if f < n {
                s[f * SPEAKERS + k]
            } else {
                f32::INFINITY
            });
        }
    }
    let sentinel = scored * SPEAKERS;
    let mut picked: Vec<usize> = top_k(&flat, CACHE)
        .into_iter()
        .map(|i| {
            if flat[i] == f32::NEG_INFINITY {
                sentinel
            } else {
                i
            }
        })
        .collect();
    picked.sort_unstable();
    let mut out_e = Vec::with_capacity(CACHE * HIDDEN);
    let mut out_p = Vec::with_capacity(CACHE * SPEAKERS);
    for i in picked {
        let frame = if i == sentinel {
            n
        } else {
            (i % scored).min(n)
        };
        if frame == n {
            out_e.extend_from_slice(silence);
            out_p.extend(std::iter::repeat_n(0.0, SPEAKERS));
        } else {
            out_e.extend_from_slice(&embeds[frame * HIDDEN..(frame + 1) * HIDDEN]);
            out_p.extend_from_slice(&probs[frame * SPEAKERS..(frame + 1) * SPEAKERS]);
        }
    }
    (out_e, out_p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(frames: usize, speaker: usize, seed: f32) -> (Vec<f32>, Vec<f32>) {
        let embeds: Vec<f32> = (0..frames * HIDDEN)
            .map(|i| ((i as f32) * 0.001 + seed).sin())
            .collect();
        let mut logits = vec![-6.0f32; frames * SUB * SPEAKERS];
        for f in 0..frames * SUB {
            logits[f * SPEAKERS + speaker] = 6.0;
        }
        (embeds, logits)
    }

    #[test]
    fn the_fifo_fills_then_moves_frames_to_the_cache() {
        let mut c = SpeakerCache::offline();
        let silence = vec![0.0; HIDDEN];
        let (e, l) = chunk(30, 0, 0.0);
        c.update(&e, &l, &silence, 30, &[1; 30]);
        assert_eq!((c.n_cache, c.frames() - c.n_cache), (0, 30));
        let (e2, l2) = chunk(340, 1, 1.0);
        let mut logits = vec![-6.0f32; 30 * SUB * SPEAKERS];
        logits.extend_from_slice(&l2);
        c.update(&e2, &logits, &silence, 340, &vec![1; 370]);
        // 370 frames queued: 330 (more than the 300-frame period) move on, 40 stay; 330 > 264 compresses
        assert_eq!(c.frames() - c.n_cache, 40);
        assert_eq!(c.n_cache, CACHE);
        assert!(c.compressed);
    }

    #[test]
    fn a_compressed_cache_keeps_frames_of_every_speaker_and_their_silence_slots() {
        let mut probs = vec![0f32; 400 * SPEAKERS];
        for f in 0..400 {
            probs[f * SPEAKERS + if f < 300 { 0 } else { 1 }] = 0.95;
        }
        let embeds: Vec<f32> = (0..400 * HIDDEN).map(|i| i as f32).collect();
        let (e, p) = compress(&embeds, &probs, &vec![-1.0; HIDDEN]);
        assert_eq!(e.len() / HIDDEN, CACHE);
        let speaker1 = (0..CACHE).filter(|f| p[f * SPEAKERS + 1] > 0.5).count();
        assert!(
            speaker1 >= floor_rate(0.5),
            "speaker 1 kept {speaker1} frames"
        );
        let silence = (0..CACHE).filter(|f| e[f * HIDDEN] == -1.0).count();
        assert!(silence >= 1);
    }

    #[test]
    fn top_k_handles_nan_and_signed_zero_without_panicking() {
        let mut values = vec![0.0f32; 64];
        for (i, slot) in values.iter_mut().enumerate() {
            *slot = match i % 7 {
                0 => f32::NAN,
                1 => f32::NEG_INFINITY,
                2 => -0.0,
                3 => 0.0,
                4 => 1.5,
                5 => f32::INFINITY,
                _ => -2.0 + i as f32 * 0.1,
            };
        }
        let picked = top_k(&values, 16);
        assert_eq!(picked.len(), 16);
        for &idx in &picked {
            assert!(!values[idx].is_nan());
        }
        let zeros = top_k(&[-0.0, 0.0, -0.0, 0.0], 4);
        assert_eq!(zeros, vec![0, 1, 2, 3]);
    }
}
