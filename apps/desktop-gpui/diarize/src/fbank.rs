use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex32};

pub const SAMPLE_RATE: usize = 16_000;
pub const NUM_BINS: usize = 80;
const FRAME_LEN: usize = 400;
const FRAME_SHIFT: usize = 160;
const FFT_LEN: usize = 512;
const PREEMPHASIS: f32 = 0.97;
const LOW_HZ: f32 = 20.0;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Window {
    #[default]
    Povey,
    Hamming,
}

/// Log mel filterbank features computed the way the speaker models were
/// trained: 25 ms windows every 10 ms, DC removal, pre-emphasis, a 512-point
/// power spectrum and 80 triangular mel bins from 20 Hz to Nyquist, with
/// frames snipped to the edges and no dither.
#[derive(Clone, Copy)]
struct BankSpan {
    power_start: usize,
    weight_start: usize,
    len: usize,
}

pub struct Fbank {
    window: Vec<f32>,
    bank_spans: Vec<BankSpan>,
    bank_weights: Vec<f32>,
    fft: Arc<dyn RealToComplex<f32>>,
    frame: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    power: Vec<f32>,
}

impl Default for Fbank {
    fn default() -> Self {
        Self::new(Window::Povey)
    }
}

impl Fbank {
    pub fn new(window: Window) -> Self {
        let window = (0..FRAME_LEN)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI * i as f64 / (FRAME_LEN - 1) as f64;
                match window {
                    Window::Povey => (0.5 - 0.5 * a.cos()).powf(0.85) as f32,
                    Window::Hamming => (0.54 - 0.46 * a.cos()) as f32,
                }
            })
            .collect();
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_LEN);
        let spectrum = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        let raw_banks = mel_banks();
        let total_weights: usize = raw_banks.iter().map(|(_, w)| w.len()).sum();
        let mut bank_spans = Vec::with_capacity(raw_banks.len());
        let mut bank_weights = Vec::with_capacity(total_weights);
        for (first, weights) in raw_banks {
            let weight_start = bank_weights.len();
            let len = weights.len();
            bank_weights.extend_from_slice(&weights);
            bank_spans.push(BankSpan {
                power_start: first,
                weight_start,
                len,
            });
        }
        Self {
            window,
            bank_spans,
            bank_weights,
            fft,
            frame: vec![0.0; FFT_LEN],
            spectrum,
            scratch,
            power: vec![0.0; FFT_LEN / 2 + 1],
        }
    }

    pub fn frames(samples: usize) -> usize {
        if samples < FRAME_LEN {
            0
        } else {
            1 + (samples - FRAME_LEN) / FRAME_SHIFT
        }
    }

    /// Appends `frames(samples.len()) * NUM_BINS` values to `out`, scaling the
    /// samples by `scale` first, and subtracts the per-bin mean over the
    /// frames when `mean_normalize` is set.
    pub fn compute(
        &mut self,
        samples: &[f32],
        scale: f32,
        mean_normalize: bool,
        out: &mut Vec<f32>,
    ) {
        let frames = Self::frames(samples.len());
        let base = out.len();
        out.reserve(frames * NUM_BINS);
        let mut mel_row = [0.0_f32; NUM_BINS];
        for f in 0..frames {
            let chunk = &samples[f * FRAME_SHIFT..f * FRAME_SHIFT + FRAME_LEN];
            prepare_frame(chunk, &self.window, scale, &mut self.frame);
            if self
                .fft
                .process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch)
                .is_err()
            {
                out.extend(std::iter::repeat_n(f32::EPSILON.ln(), NUM_BINS));
                continue;
            }
            compute_power_spectrum(&self.spectrum, &mut self.power);
            for (slot, span) in mel_row.iter_mut().zip(&self.bank_spans) {
                let weights = &self.bank_weights[span.weight_start..span.weight_start + span.len];
                let energy = dot_f32(
                    weights,
                    &self.power[span.power_start..span.power_start + span.len],
                );
                *slot = energy.max(f32::EPSILON).ln();
            }
            out.extend_from_slice(&mel_row);
        }
        if mean_normalize && frames > 0 {
            mean_normalize_rows(&mut out[base..], frames);
        }
    }
}

fn prepare_frame(chunk: &[f32], window: &[f32], scale: f32, frame: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { prepare_frame_avx2(chunk, window, scale, frame) };
            return;
        }
    }
    let mean = chunk.iter().sum::<f32>() * scale / FRAME_LEN as f32;
    let first = chunk[0] * scale - mean;
    frame[0] = (first - PREEMPHASIS * first) * window[0];
    let mut prev = first;
    for i in 1..FRAME_LEN {
        let cur = chunk[i] * scale - mean;
        frame[i] = (cur - PREEMPHASIS * prev) * window[i];
        prev = cur;
    }
    frame[FRAME_LEN..].fill(0.0);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn prepare_frame_avx2(chunk: &[f32], window: &[f32], scale: f32, frame: &mut [f32]) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_loadu_ps, _mm256_mul_ps, _mm256_set1_ps, _mm256_setzero_ps,
        _mm256_storeu_ps, _mm256_sub_ps,
    };

    let c_ptr = chunk.as_ptr();
    let w_ptr = window.as_ptr();
    let f_ptr = frame.as_mut_ptr();

    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 16 <= FRAME_LEN {
        acc0 = _mm256_add_ps(acc0, unsafe { _mm256_loadu_ps(c_ptr.add(i)) });
        acc1 = _mm256_add_ps(acc1, unsafe { _mm256_loadu_ps(c_ptr.add(i + 8)) });
        i += 16;
    }
    let mut lanes = [0.0_f32; 8];
    unsafe { _mm256_storeu_ps(lanes.as_mut_ptr(), _mm256_add_ps(acc0, acc1)) };
    let sum: f32 = lanes.iter().sum::<f32>() + chunk[i..FRAME_LEN].iter().sum::<f32>();
    let mean = sum * scale / FRAME_LEN as f32;

    let first = chunk[0] * scale - mean;
    frame[0] = (first - PREEMPHASIS * first) * window[0];

    let v_scale = _mm256_set1_ps(scale);
    let v_mean = _mm256_set1_ps(mean);
    let v_pre = _mm256_set1_ps(PREEMPHASIS);
    let mut j = 1usize;
    while j + 8 <= FRAME_LEN {
        let cur = _mm256_sub_ps(
            _mm256_mul_ps(unsafe { _mm256_loadu_ps(c_ptr.add(j)) }, v_scale),
            v_mean,
        );
        let prev = _mm256_sub_ps(
            _mm256_mul_ps(unsafe { _mm256_loadu_ps(c_ptr.add(j - 1)) }, v_scale),
            v_mean,
        );
        let pre = _mm256_sub_ps(cur, _mm256_mul_ps(v_pre, prev));
        let win = unsafe { _mm256_loadu_ps(w_ptr.add(j)) };
        unsafe { _mm256_storeu_ps(f_ptr.add(j), _mm256_mul_ps(pre, win)) };
        j += 8;
    }
    while j < FRAME_LEN {
        let cur = chunk[j] * scale - mean;
        let prev = chunk[j - 1] * scale - mean;
        frame[j] = (cur - PREEMPHASIS * prev) * window[j];
        j += 1;
    }
    frame[FRAME_LEN..].fill(0.0);
}

fn compute_power_spectrum(spectrum: &[Complex32], power: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { compute_power_spectrum_avx2(spectrum, power) };
            return;
        }
    }
    for (p, c) in power.iter_mut().zip(spectrum) {
        *p = c.norm_sqr();
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn compute_power_spectrum_avx2(spectrum: &[Complex32], power: &mut [f32]) {
    use std::arch::x86_64::{
        _mm256_castps_si256, _mm256_castsi256_ps, _mm256_hadd_ps, _mm256_loadu_ps, _mm256_mul_ps,
        _mm256_permute4x64_epi64, _mm256_storeu_ps,
    };

    let n = power.len().min(spectrum.len());
    let s_ptr = spectrum.as_ptr().cast::<f32>();
    let p_ptr = power.as_mut_ptr();
    let mut i = 0usize;
    while i + 8 <= n {
        let v0 = unsafe { _mm256_loadu_ps(s_ptr.add(i * 2)) };
        let v1 = unsafe { _mm256_loadu_ps(s_ptr.add(i * 2 + 8)) };
        let sq0 = _mm256_mul_ps(v0, v0);
        let sq1 = _mm256_mul_ps(v1, v1);
        let h = _mm256_hadd_ps(sq0, sq1);
        let ordered = _mm256_castsi256_ps(_mm256_permute4x64_epi64::<0xD8>(_mm256_castps_si256(h)));
        unsafe { _mm256_storeu_ps(p_ptr.add(i), ordered) };
        i += 8;
    }
    for (p, c) in power[i..n].iter_mut().zip(&spectrum[i..n]) {
        *p = c.norm_sqr();
    }
}

fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn mean_normalize_rows(data: &mut [f32], frames: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { mean_normalize_rows_avx2(data, frames) };
            return;
        }
    }
    let mut mean = [0f32; NUM_BINS];
    for row in data.as_chunks::<NUM_BINS>().0 {
        for (m, v) in mean.iter_mut().zip(row) {
            *m += v;
        }
    }
    let inv = 1.0 / frames as f32;
    for m in &mut mean {
        *m *= inv;
    }
    for row in data.as_chunks_mut::<NUM_BINS>().0 {
        for (v, m) in row.iter_mut().zip(&mean) {
            *v -= m;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn mean_normalize_rows_avx2(data: &mut [f32], frames: usize) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_loadu_ps, _mm256_mul_ps, _mm256_set1_ps, _mm256_setzero_ps,
        _mm256_storeu_ps, _mm256_sub_ps,
    };

    const CHUNKS: usize = NUM_BINS / 8;
    let mut acc = [_mm256_setzero_ps(); CHUNKS];
    for row in data.as_chunks::<NUM_BINS>().0 {
        let r_ptr = row.as_ptr();
        for (c, slot) in acc.iter_mut().enumerate() {
            *slot = _mm256_add_ps(*slot, unsafe { _mm256_loadu_ps(r_ptr.add(c * 8)) });
        }
    }
    let v_inv = _mm256_set1_ps(1.0 / frames as f32);
    for slot in &mut acc {
        *slot = _mm256_mul_ps(*slot, v_inv);
    }
    for row in data.as_chunks_mut::<NUM_BINS>().0 {
        let r_ptr = row.as_mut_ptr();
        for (c, &m) in acc.iter().enumerate() {
            let v = unsafe { _mm256_loadu_ps(r_ptr.add(c * 8)) };
            unsafe { _mm256_storeu_ps(r_ptr.add(c * 8), _mm256_sub_ps(v, m)) };
        }
    }
}

fn mel(hz: f32) -> f32 {
    1127.0 * (1.0 + hz / 700.0).ln()
}

fn mel_banks() -> Vec<(usize, Vec<f32>)> {
    let bin_hz = SAMPLE_RATE as f32 / FFT_LEN as f32;
    let low = mel(LOW_HZ);
    let high = mel(SAMPLE_RATE as f32 / 2.0);
    let delta = (high - low) / (NUM_BINS + 1) as f32;
    (0..NUM_BINS)
        .map(|m| {
            let left = low + m as f32 * delta;
            let center = left + delta;
            let right = center + delta;
            let mut first = None;
            let mut weights = Vec::new();
            for i in 0..FFT_LEN / 2 {
                let x = mel(bin_hz * i as f32);
                let w = if x > left && x < right {
                    if x <= center {
                        (x - left) / (center - left)
                    } else {
                        (right - x) / (right - center)
                    }
                } else {
                    0.0
                };
                if w > 0.0 {
                    first.get_or_insert(i);
                    weights.push(w);
                } else if first.is_some() {
                    break;
                }
            }
            (first.unwrap_or(0), weights)
        })
        .collect()
}
