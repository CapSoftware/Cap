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
    /// Cached frames, `HIDDEN` values each, and their speaker probabilities.
    embeds: Vec<f32>,
    probs: Vec<f32>,
    fifo: Vec<f32>,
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
            embeds: Vec::new(),
            probs: Vec::new(),
            fifo: Vec::new(),
            compressed: false,
        }
    }

    pub fn frames(&self) -> usize {
        (self.embeds.len() + self.fifo.len()) / HIDDEN
    }

    /// The frames the next chunk attends to: cache then FIFO.
    pub fn embeds(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.embeds.len() + self.fifo.len());
        out.extend_from_slice(&self.embeds);
        out.extend_from_slice(&self.fifo);
        out
    }

    /// Pushes a processed chunk.
    ///
    /// `input_embeds`: the step's encoder input (cached frames, then the
    /// chunk's frames including look-ahead); `logits`: its speaker logits at
    /// the spectrogram rate (`SUB` per encoder frame); `mask`: valid encoder
    /// frames of the step; `n_chunk`: chunk frames that join the FIFO.
    pub fn update(
        &mut self,
        input_embeds: &[f32],
        logits: &[f32],
        silence: &[f32],
        n_chunk: usize,
        mask: &[f32],
    ) {
        let n_cache = self.embeds.len() / HIDDEN;
        let n_fifo = self.fifo.len() / HIDDEN;
        let start = n_cache + n_fifo;
        let queued = n_fifo + n_chunk;
        let input = &input_embeds[..(start + n_chunk) * HIDDEN];
        if queued <= self.fifo_length {
            self.fifo.extend_from_slice(&input[start * HIDDEN..]);
            return;
        }
        let popped = self
            .update_period
            .max(queued - self.fifo_length)
            .min(queued);
        // Before compression the model re-scores the entire cache. After
        // compression its probabilities stay fixed. The retained FIFO and
        // look-ahead frames will be scored again in the next chunk.
        if !self.compressed {
            self.probs.clear();
        }
        let first = self.probs.len() / SPEAKERS;
        let end = n_cache + popped;
        self.probs.reserve((end - first) * SPEAKERS);
        for (e, &valid) in mask[..end].iter().enumerate().skip(first) {
            for s in 0..SPEAKERS {
                let mut acc = 0f32;
                for k in 0..SUB {
                    let l = logits[(e * SUB + k) * SPEAKERS + s];
                    acc += 1.0 / (1.0 + (-l).exp());
                }
                self.probs.push(acc / SUB as f32 * valid);
            }
        }
        // The encoder input already has the cache, FIFO and chunk in order.
        let (stored, retained) = input.split_at(end * HIDDEN);
        self.fifo.clear();
        self.fifo.extend_from_slice(retained);
        if end > CACHE {
            (self.embeds, self.probs) = compress(stored, &self.probs, silence);
            self.compressed = true;
        } else {
            self.embeds.extend_from_slice(&stored[n_cache * HIDDEN..]);
        }
    }
}

fn scores(probs: &[f32], n: usize) -> Vec<f32> {
    let min_positive = floor_rate(0.5);
    let mut s = vec![f32::NEG_INFINITY; n * SPEAKERS];
    for f in 0..n {
        let row = &probs[f * SPEAKERS..(f + 1) * SPEAKERS];
        let lc_sum: f32 = row
            .iter()
            .map(|p| (1.0 - p).max(SCORE_THRESHOLD).ln())
            .sum();
        for k in 0..SPEAKERS {
            let p = row[k];
            if p > 0.5 {
                let lp = p.max(SCORE_THRESHOLD).ln();
                let lc = (1.0 - p).max(SCORE_THRESHOLD).ln();
                s[f * SPEAKERS + k] = lp - lc + lc_sum - LN_HALF;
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

/// Indices of the `k` largest values (ties: lowest index first).
fn top_k(values: &[f32], k: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..values.len()).collect();
    let compare = |&a: &usize, &b: &usize| {
        sort_key(values[b])
            .total_cmp(&sort_key(values[a]))
            .then(a.cmp(&b))
    };
    if k < idx.len() {
        idx.select_nth_unstable_by(k, compare);
        idx.truncate(k);
    }
    idx.sort_unstable_by(compare);
    idx
}

fn boost(scores: &mut [f32], n: usize, k: usize, amount: f32) {
    for s in 0..SPEAKERS {
        let column: Vec<f32> = (0..n).map(|f| scores[f * SPEAKERS + s]).collect();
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
        c.update(&e, &l, &silence, 30, &[1.0; 30]);
        assert_eq!((c.embeds.len() / HIDDEN, c.fifo.len() / HIDDEN), (0, 30));
        let mut input = c.embeds();
        let (e2, l2) = chunk(340, 1, 1.0);
        input.extend_from_slice(&e2);
        let mut logits = vec![-6.0f32; 30 * SUB * SPEAKERS];
        logits.extend_from_slice(&l2);
        c.update(&input, &logits, &silence, 340, &vec![1.0; 370]);
        // 370 frames queued: 330 (more than the 300-frame period) move on, 40 stay; 330 > 264 compresses
        assert_eq!(c.fifo.len() / HIDDEN, 40);
        assert_eq!(c.embeds.len() / HIDDEN, CACHE);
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

    #[test]
    fn selecting_frames_keeps_the_same_ties_as_a_full_sort() {
        let values: Vec<_> = (0..522)
            .map(|i| match i % 29 {
                0 => f32::NEG_INFINITY,
                1 => f32::NAN,
                2 => f32::INFINITY,
                3 => -0.,
                _ => (i % 12) as f32,
            })
            .collect();
        let mut ranked: Vec<_> = (0..values.len()).collect();
        ranked.sort_by(|&a, &b| sort_key(values[b]).total_cmp(&sort_key(values[a])));
        for k in [0, 1, 24, 48, CACHE, values.len(), values.len() + 1] {
            assert_eq!(top_k(&values, k), ranked[..k.min(values.len())]);
        }
    }

    #[test]
    fn cache_matches_full_frame_pooling_across_fifo_and_compression() {
        let mut cache = SpeakerCache::new(40, 80);
        let silence = vec![-1.; HIDDEN];
        let mut stored = Vec::new();
        let mut queued = Vec::new();
        let mut compressed = false;
        let mut probs = Vec::new();
        for (step, count) in [20, 25, 50, 120, 40, 150, 10, 340].into_iter().enumerate() {
            let mut input = cache.embeds();
            input.extend((0..(count + 40) * HIDDEN).map(|i| (step * 1_000_000 + i) as f32));
            let n = input.len() / HIDDEN;
            let logits: Vec<_> = (0..n * SUB * SPEAKERS)
                .map(|i| ((i + step) % 17) as f32 - 9.)
                .collect();
            let mask: Vec<_> = (0..n).map(|i| f32::from(i % 23 != 4)).collect();
            let pooled: Vec<_> = logits
                .as_chunks::<{ SUB * SPEAKERS }>()
                .0
                .iter()
                .zip(&mask)
                .flat_map(|(frame, valid)| {
                    (0..SPEAKERS).map(move |s| {
                        frame
                            .as_chunks::<SPEAKERS>()
                            .0
                            .iter()
                            .map(|row| 1. / (1. + (-row[s]).exp()))
                            .sum::<f32>()
                            / SUB as f32
                            * valid
                    })
                })
                .collect();
            let start = stored.len() + queued.len();
            queued.extend_from_slice(&input[start..start + count * HIDDEN]);
            let n_fifo = queued.len() / HIDDEN;
            if n_fifo > 40 {
                let moved = 80.max(n_fifo - 40).min(n_fifo);
                let n_cache = stored.len() / HIDDEN;
                if !compressed {
                    probs = pooled[..n_cache * SPEAKERS].to_vec();
                }
                probs.extend_from_slice(&pooled[n_cache * SPEAKERS..(n_cache + moved) * SPEAKERS]);
                stored.extend(queued.drain(..moved * HIDDEN));
                if stored.len() > CACHE * HIDDEN {
                    (stored, probs) = compress(&stored, &probs, &silence);
                    compressed = true;
                }
            }
            cache.update(&input, &logits, &silence, count, &mask);
            assert_eq!(cache.probs, probs);
            assert_eq!(cache.embeds, stored);
            assert_eq!(cache.fifo, queued);
        }
    }

    #[test]
    #[ignore]
    fn bench_speaker_cache() {
        let frames = CACHE + 40 + 340 + 40;
        let (data, mut logits) = chunk(frames, 0, 0.1);
        for (i, logit) in logits.iter_mut().enumerate() {
            let speaker = (i / (SPEAKERS * SUB * 50)) % SPEAKERS;
            *logit = if i % SPEAKERS == speaker { 5.0 } else { -5.0 } + (i % 17) as f32 * 0.05;
        }
        let silence = vec![0.; HIDDEN];
        let mask = vec![1.; frames];
        let mut times = Vec::new();
        for _ in 0..9 {
            let mut cache = SpeakerCache::offline();
            let start = std::time::Instant::now();
            for _ in 0..264 {
                let mut input = cache.embeds();
                input.extend_from_slice(&data[..(340 + 40) * HIDDEN]);
                let n = input.len() / HIDDEN;
                cache.update(
                    &input,
                    &logits[..n * SPEAKERS * SUB],
                    &silence,
                    340,
                    &mask[..n],
                );
                std::hint::black_box(&cache);
            }
            times.push(start.elapsed());
            assert_eq!(cache.frames(), CACHE + 40);
        }
        times.sort_unstable();
        eprintln!("264 cache updates, median {:?}", times[4]);
    }
}
