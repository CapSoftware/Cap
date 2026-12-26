use crate::VoiceProfile;
use std::collections::VecDeque;

const SAMPLE_RATE: f64 = 48_000.0;
const COMP_RATIO: f64 = 2.0;
const COMP_ATTACK_MS: f64 = 15.0;
const COMP_RELEASE_MS: f64 = 180.0;
const COMP_KNEE: f64 = 2.828;

const LIMITER_LIMIT: f64 = 0.841_395;
const LIMITER_LIMIT_F32: f32 = 0.841_395;
const LIMITER_ATTACK_SAMPLES: usize = 240;
const LIMITER_RELEASE_SAMPLES: f64 = 0.080 * SAMPLE_RATE;

const FIR_TAPS: usize = 32;
const FIR_CENTER: usize = 15;
const FIR_LOOKAHEAD: usize = FIR_TAPS - 1 - FIR_CENTER;
const FIR_SKIP_THRESHOLD: f32 = 0.35;
const FIR_OVERSAMPLE: usize = 16;
const FIR_INTERSAMPLE_HEADROOM: f32 = 1.01;
const PEAK_HOLD_LEN: usize = FIR_LOOKAHEAD + 1;

type FirPhases = [f32; FIR_OVERSAMPLE];
static FIR_COEFFICIENTS: std::sync::LazyLock<[FirPhases; FIR_TAPS]> =
    std::sync::LazyLock::new(|| {
        let mut coefficients = [[0.0; FIR_OVERSAMPLE]; FIR_TAPS];
        coefficients[FIR_CENTER][0] = 1.0;
        for phase in 1..FIR_OVERSAMPLE {
            let fraction = phase as f64 / FIR_OVERSAMPLE as f64;
            let mut sum = 0.0;
            for (tap, row) in coefficients.iter_mut().enumerate() {
                let x = tap as f64 - FIR_CENTER as f64 - fraction;
                let angle = std::f64::consts::PI * x;
                let radius = x / FIR_LOOKAHEAD as f64;
                let window = bessel_i0(9.0 * (1.0 - radius * radius).sqrt());
                row[phase] = (angle.sin() / angle * window) as f32;
                sum += row[phase];
            }
            for row in &mut coefficients {
                row[phase] /= sum;
            }
        }
        coefficients
    });

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..=24 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

const MAX_ABS_DB: f32 = 120.0;
const MAX_INPUT_SAMPLE: f32 = 1.0e6;

fn db_to_linear(db: f32) -> f64 {
    if db.is_finite() {
        10.0_f64.powf(f64::from(db.clamp(-MAX_ABS_DB, MAX_ABS_DB)) / 20.0)
    } else {
        1.0
    }
}

#[inline]
fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-MAX_INPUT_SAMPLE, MAX_INPUT_SAMPLE)
    } else {
        0.0
    }
}

fn hermite_interpolation(x: f64, x0: f64, x1: f64, p0: f64, p1: f64, m0: f64, m1: f64) -> f64 {
    let width = x1 - x0;
    let t = (x - x0) / width;
    let t2 = t * t;
    let t3 = t2 * t;
    let ct0 = p0;
    let ct1 = m0 * width;
    let ct2 = -3.0 * p0 - 2.0 * m0 * width + 3.0 * p1 - m1 * width;
    let ct3 = 2.0 * p0 + m0 * width - 2.0 * p1 + m1 * width;
    ct3 * t3 + ct2 * t2 + ct1 * t + ct0
}

struct VoiceCompressor {
    input_gain: f64,
    makeup_gain: f64,
    threshold: f64,
    lin_knee_start_sq: f64,
    lin_knee_stop_sq: f64,
    knee_start: f64,
    knee_stop: f64,
    compressed_knee_stop: f64,
    attack_coeff: f64,
    release_coeff: f64,
    lin_slope: f64,
}

impl VoiceCompressor {
    fn new(channels: usize, profile: VoiceProfile) -> Self {
        let threshold = if channels == 1 {
            f64::from(0.125_f32 * std::f32::consts::SQRT_2)
        } else {
            0.125
        };
        let lin_knee_sqrt = COMP_KNEE.sqrt();
        let lin_knee_start = threshold / lin_knee_sqrt;
        let lin_knee_stop = threshold * lin_knee_sqrt;
        let thres = threshold.ln();
        let knee_start = lin_knee_start.ln();
        let knee_stop = lin_knee_stop.ln();
        let compressed_knee_stop = thres + (knee_stop - thres) / COMP_RATIO;
        let attack_coeff = (1.0 / (COMP_ATTACK_MS * SAMPLE_RATE / 4000.0)).min(1.0);
        let release_coeff = (1.0 / (COMP_RELEASE_MS * SAMPLE_RATE / 4000.0)).min(1.0);

        Self {
            input_gain: db_to_linear(profile.gain_db),
            makeup_gain: db_to_linear(profile.makeup_db),
            threshold,
            lin_knee_start_sq: lin_knee_start * lin_knee_start,
            lin_knee_stop_sq: lin_knee_stop * lin_knee_stop,
            knee_start,
            knee_stop,
            compressed_knee_stop,
            attack_coeff,
            release_coeff,
            lin_slope: 0.0,
        }
    }

    #[inline]
    fn process_frame(&mut self, channels: usize, frame: [f32; 2]) -> [f32; 2] {
        let s0 = f64::from(frame[0]) * self.input_gain;
        let s1 = f64::from(frame[1]) * self.input_gain;
        let avg_abs = if channels == 1 {
            s0.abs()
        } else {
            0.5 * (s0.abs() + s1.abs())
        };
        let abs_sq = avg_abs * avg_abs;
        let coeff = if abs_sq > self.lin_slope {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.lin_slope += (abs_sq - self.lin_slope) * coeff;

        let gain = if self.lin_slope <= self.lin_knee_start_sq {
            self.makeup_gain
        } else if self.lin_slope >= self.lin_knee_stop_sq {
            (self.threshold / self.lin_slope.sqrt()).sqrt() * self.makeup_gain
        } else {
            let slope = 0.5 * self.lin_slope.ln();
            let delta = hermite_interpolation(
                slope,
                self.knee_start,
                self.knee_stop,
                self.knee_start,
                self.compressed_knee_stop,
                1.0,
                1.0 / COMP_RATIO,
            );
            (delta - slope).exp() * self.makeup_gain
        };

        [(s0 * gain) as f32, (s1 * gain) as f32]
    }
}

struct TruePeakDetector {
    history: [[f32; FIR_TAPS * 2]; 2],
    write_pos: usize,
    quiet_run: usize,
    primed: usize,
}

impl TruePeakDetector {
    fn new() -> Self {
        Self {
            history: [[0.0; FIR_TAPS * 2]; 2],
            write_pos: 0,
            quiet_run: FIR_TAPS,
            primed: 0,
        }
    }

    #[inline]
    fn push(&mut self, channels: usize, sample: [f32; 2]) -> Option<([f32; 2], f32)> {
        let pos = self.write_pos;
        self.history[0][pos] = sample[0];
        self.history[0][pos + FIR_TAPS] = sample[0];
        if channels == 2 {
            self.history[1][pos] = sample[1];
            self.history[1][pos + FIR_TAPS] = sample[1];
        }
        let max_in = if channels == 1 {
            sample[0].abs()
        } else {
            sample[0].abs().max(sample[1].abs())
        };
        if max_in < FIR_SKIP_THRESHOLD {
            self.quiet_run = (self.quiet_run + 1).min(FIR_TAPS);
        } else {
            self.quiet_run = 0;
        }
        self.write_pos = (pos + 1) & (FIR_TAPS - 1);

        if self.primed < FIR_LOOKAHEAD {
            self.primed += 1;
            return None;
        }
        if self.primed == FIR_LOOKAHEAD {
            for k in 1..=FIR_CENTER {
                let dst = FIR_TAPS - k;
                for ch in 0..channels {
                    let reflected = self.history[ch][k];
                    self.history[ch][dst] = reflected;
                    self.history[ch][dst + FIR_TAPS] = reflected;
                }
            }
            self.primed += 1;
        }

        let start = self.write_pos;
        let center = [
            self.history[0][start + FIR_CENTER],
            if channels == 2 {
                self.history[1][start + FIR_CENTER]
            } else {
                0.0
            },
        ];

        let mut peak = if channels == 1 {
            center[0].abs()
        } else {
            center[0].abs().max(center[1].abs())
        };

        if self.quiet_run < FIR_TAPS {
            for ch in 0..channels {
                let win = &self.history[ch][start..start + FIR_TAPS];
                let mut phases = [0.0_f32; FIR_OVERSAMPLE];
                for (&sample, row) in win.iter().zip(FIR_COEFFICIENTS.iter()) {
                    for (value, &coefficient) in phases.iter_mut().zip(row) {
                        *value += sample * coefficient;
                    }
                }
                let maximum = phases.into_iter().map(f32::abs).fold(0.0, f32::max);
                peak = peak.max(maximum * FIR_INTERSAMPLE_HEADROOM);
            }
        }

        Some((center, peak))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LimiterMode {
    Idle,
    Attack { remaining: usize },
    Release,
}

struct LookaheadLimiter {
    buffer: [[f32; 2]; LIMITER_ATTACK_SAMPLES],
    peaks: [f32; LIMITER_ATTACK_SAMPLES],
    hold: [f32; PEAK_HOLD_LEN],
    hold_pos: usize,
    hold_active: usize,
    pos: usize,
    primed: usize,
    att: f64,
    delta: f64,
    mode: LimiterMode,
}

impl LookaheadLimiter {
    fn new() -> Self {
        Self {
            buffer: [[0.0; 2]; LIMITER_ATTACK_SAMPLES],
            peaks: [0.0; LIMITER_ATTACK_SAMPLES],
            hold: [0.0; PEAK_HOLD_LEN],
            hold_pos: 0,
            hold_active: 0,
            pos: 0,
            primed: 0,
            att: 1.0,
            delta: 0.0,
            mode: LimiterMode::Idle,
        }
    }

    #[inline]
    fn push(&mut self, sample: [f32; 2], peak: f32) -> Option<[f32; 2]> {
        self.hold[self.hold_pos] = peak;
        self.hold_pos += 1;
        if self.hold_pos == PEAK_HOLD_LEN {
            self.hold_pos = 0;
        }
        let eff_peak = if peak > LIMITER_LIMIT_F32 {
            self.hold_active = FIR_LOOKAHEAD;
            self.hold.iter().copied().fold(peak, f32::max)
        } else if self.hold_active > 0 {
            self.hold_active -= 1;
            self.hold.iter().copied().fold(peak, f32::max)
        } else {
            peak
        };

        let oldest = self.buffer[self.pos];
        let oldest_peak = self.peaks[self.pos];
        if oldest_peak > LIMITER_LIMIT_F32 {
            self.att = self.att.min(LIMITER_LIMIT / f64::from(oldest_peak));
        }

        let emitted = if self.primed < LIMITER_ATTACK_SAMPLES {
            self.primed += 1;
            None
        } else {
            let gain = self.att as f32;
            Some([oldest[0] * gain, oldest[1] * gain])
        };

        let cur_slot = self.pos;
        self.buffer[cur_slot] = sample;
        self.peaks[cur_slot] = eff_peak;
        self.pos += 1;
        if self.pos == LIMITER_ATTACK_SAMPLES {
            self.pos = 0;
        }

        let back_steps = if peak > LIMITER_LIMIT_F32 {
            let max_back = FIR_CENTER.min(self.primed.saturating_sub(1));
            for k in 1..=max_back {
                let prev_slot = (cur_slot + LIMITER_ATTACK_SAMPLES - k) % LIMITER_ATTACK_SAMPLES;
                self.peaks[prev_slot] = self.peaks[prev_slot].max(peak);
            }
            max_back
        } else {
            0
        };

        if matches!(self.mode, LimiterMode::Attack { remaining: 0 }) {
            self.rescan_lookahead();
        } else if eff_peak > LIMITER_LIMIT_F32 {
            if peak > LIMITER_LIMIT_F32 {
                let dist = LIMITER_ATTACK_SAMPLES - back_steps;
                let req = LIMITER_LIMIT / f64::from(peak);
                let slope = (req - self.att) / dist as f64;
                if slope < self.delta {
                    self.delta = slope;
                    self.mode = LimiterMode::Attack { remaining: dist };
                }
            }
            if eff_peak > peak {
                let req = LIMITER_LIMIT / f64::from(eff_peak);
                let slope = (req - self.att) / LIMITER_ATTACK_SAMPLES as f64;
                if slope < self.delta {
                    self.delta = slope;
                    self.mode = LimiterMode::Attack {
                        remaining: LIMITER_ATTACK_SAMPLES,
                    };
                }
            }
        }

        match self.mode {
            LimiterMode::Idle => {}
            LimiterMode::Attack { remaining } => {
                self.att = (self.att + self.delta).clamp(0.0, 1.0);
                self.mode = LimiterMode::Attack {
                    remaining: remaining.saturating_sub(1),
                };
            }
            LimiterMode::Release => {
                self.att += self.delta;
                if self.att >= 1.0 {
                    self.att = 1.0;
                    self.delta = 0.0;
                    self.mode = LimiterMode::Idle;
                }
            }
        }

        emitted
    }

    fn rescan_lookahead(&mut self) {
        let mut best_delta = if self.att < 1.0 {
            (1.0 - self.att) / LIMITER_RELEASE_SAMPLES
        } else {
            0.0
        };
        let mut best_dist = 0usize;

        for k in 0..LIMITER_ATTACK_SAMPLES {
            let idx = (self.pos + k) % LIMITER_ATTACK_SAMPLES;
            let p = self.peaks[idx];
            if p > LIMITER_LIMIT_F32 {
                let dist = k + 1;
                let req = LIMITER_LIMIT / f64::from(p);
                let slope = (req - self.att) / dist as f64;
                if slope < best_delta || (best_dist > 0 && slope <= best_delta) {
                    best_delta = slope;
                    best_dist = dist;
                }
            }
        }

        if best_dist > 0 {
            self.delta = best_delta;
            self.mode = LimiterMode::Attack {
                remaining: best_dist,
            };
        } else if self.att < 1.0 {
            self.delta = best_delta;
            self.mode = LimiterMode::Release;
        } else {
            self.delta = 0.0;
            self.mode = LimiterMode::Idle;
        }
    }
}

pub(crate) struct VoiceLeveler {
    channels: usize,
    compressor: VoiceCompressor,
    detector: TruePeakDetector,
    limiter: LookaheadLimiter,
}

impl VoiceLeveler {
    pub(crate) fn new(channels: u16, profile: VoiceProfile) -> Self {
        let channels = usize::from(channels.clamp(1, 2));
        Self {
            channels,
            compressor: VoiceCompressor::new(channels, profile),
            detector: TruePeakDetector::new(),
            limiter: LookaheadLimiter::new(),
        }
    }

    pub(crate) fn process(&mut self, samples: &[f32], output: &mut VecDeque<f32>) {
        output.reserve(samples.len());
        let mut batch = [0.0_f32; 960];
        let mut batch_len = 0usize;

        if self.channels == 1 {
            for &sample in samples {
                let s = sanitize_sample(sample);
                let compressed = self.compressor.process_frame(1, [s, 0.0]);
                if let Some((delayed, peak)) = self.detector.push(1, compressed)
                    && let Some(limited) = self.limiter.push(delayed, peak)
                {
                    batch[batch_len] = limited[0];
                    batch_len += 1;
                    if batch_len == batch.len() {
                        output.extend(&batch[..batch_len]);
                        batch_len = 0;
                    }
                }
            }
        } else {
            for pair in samples.chunks_exact(2) {
                let s0 = sanitize_sample(pair[0]);
                let s1 = sanitize_sample(pair[1]);
                let compressed = self.compressor.process_frame(2, [s0, s1]);
                if let Some((delayed, peak)) = self.detector.push(2, compressed)
                    && let Some(limited) = self.limiter.push(delayed, peak)
                {
                    batch[batch_len] = limited[0];
                    batch[batch_len + 1] = limited[1];
                    batch_len += 2;
                    if batch_len == batch.len() {
                        output.extend(&batch[..batch_len]);
                        batch_len = 0;
                    }
                }
            }
        }

        if batch_len > 0 {
            output.extend(&batch[..batch_len]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_level::VoiceFilter;

    fn test_speech_like_signal(frames: usize, channels: u16) -> Vec<f32> {
        let ch = usize::from(channels);
        let mut out = Vec::with_capacity(frames * ch);
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            let env = (std::f32::consts::TAU * 3.5 * t).sin().max(0.0);
            let tone = 0.22 * (std::f32::consts::TAU * 180.0 * t).sin()
                + 0.11 * (std::f32::consts::TAU * 540.0 * t).sin()
                + 0.06 * (std::f32::consts::TAU * 1_800.0 * t).sin();
            let s = env * tone;
            out.push(s);
            if ch == 2 {
                out.push(s * 0.85);
            }
        }
        out
    }

    #[test]
    fn compressor_matches_ffmpeg_acompressor_closely() {
        ffmpeg::init().unwrap();
        let profile = VoiceProfile {
            gain_db: 9.0,
            makeup_db: 2.5,
        };
        for channels in [1u16, 2] {
            let input = test_speech_like_signal(48_000, channels);
            let threshold = if channels == 1 {
                0.125 * std::f32::consts::SQRT_2
            } else {
                0.125
            };
            let filter_desc = format!(
                "volume={}dB,acompressor=threshold={threshold}:ratio=2:attack=15:release=180:knee=2.828:makeup=1,volume={}dB",
                profile.gain_db, profile.makeup_db
            );
            let mut ff = VoiceFilter::new(channels, &filter_desc).unwrap();
            let mut expected = VecDeque::with_capacity(input.len());
            for chunk in input.chunks(4_800 * usize::from(channels)) {
                ff.process(chunk, &mut expected).unwrap();
            }

            let mut comp = VoiceCompressor::new(usize::from(channels), profile);
            let mut actual = Vec::with_capacity(input.len());
            let ch = usize::from(channels);
            for frame in input.chunks_exact(ch) {
                let pair = if ch == 1 {
                    [frame[0], 0.0]
                } else {
                    [frame[0], frame[1]]
                };
                let out = comp.process_frame(ch, pair);
                actual.push(out[0]);
                if ch == 2 {
                    actual.push(out[1]);
                }
            }

            let n = expected.len().min(actual.len());
            assert_eq!(n, input.len());
            let max_diff = expected
                .iter()
                .zip(actual.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_diff < 5e-4,
                "channels={channels}: compressor diverged from FFmpeg by {max_diff}"
            );
        }
    }

    fn measure_ebur128(samples: &[f32], channels: u16) -> (f32, f32) {
        let mut filter =
            VoiceFilter::new(channels, "ebur128=peak=true:metadata=1:framelog=quiet").unwrap();
        let mut lufs = f32::NEG_INFINITY;
        let mut tp_linear = 0.0_f32;
        let mut record = |frame: &ffmpeg::frame::Audio| {
            if let Some(v) = frame.metadata().get("lavfi.r128.I")
                && let Ok(parsed) = v.parse::<f32>()
                && parsed.is_finite()
            {
                lufs = parsed;
            }
            if let Some(v) = frame.metadata().get("lavfi.r128.true_peak")
                && let Ok(parsed) = v.parse::<f32>()
                && parsed.is_finite()
            {
                tp_linear = tp_linear.max(parsed);
            }
        };
        for chunk in samples.chunks(4_800 * usize::from(channels)) {
            filter.process_with_meta(chunk, &mut record).unwrap();
        }
        filter.flush_with_meta(&mut record).unwrap();
        let tp_dbtp = if tp_linear > 0.0 {
            20.0 * tp_linear.log10()
        } else {
            f32::NEG_INFINITY
        };
        (lufs, tp_dbtp)
    }

    fn run_native_flushed(samples: &[f32], channels: u16, profile: VoiceProfile) -> Vec<f32> {
        let mut leveler = VoiceLeveler::new(channels, profile);
        let mut out = VecDeque::with_capacity(samples.len());
        leveler.process(samples, &mut out);
        let tail = vec![0.0_f32; (LIMITER_ATTACK_SAMPLES + FIR_LOOKAHEAD) * usize::from(channels)];
        leveler.process(&tail, &mut out);
        out.into_iter().take(samples.len()).collect()
    }

    fn run_ffmpeg_flushed(samples: &[f32], channels: u16, profile: VoiceProfile) -> Vec<f32> {
        let mut ff = VoiceFilter::new(channels, &profile.filter(channels)).unwrap();
        let mut out = VecDeque::with_capacity(samples.len());
        for chunk in samples.chunks(4_800 * usize::from(channels)) {
            ff.process(chunk, &mut out).unwrap();
        }
        ff.flush_samples(&mut out).unwrap();
        out.into_iter().take(samples.len()).collect()
    }

    #[test]
    fn true_peak_limiter_catches_intersample_peaks_and_matches_ffmpeg_loudness() {
        ffmpeg::init().unwrap();

        let hot_profile = VoiceProfile {
            gain_db: 12.0,
            makeup_db: 6.0,
        };
        let intersample: Vec<f32> = (0..24_000)
            .map(|i| {
                let fade = (i as f32 / 480.0).min(1.0);
                fade * (std::f32::consts::TAU * 0.25 * (i as f32 - 0.5)).cos()
            })
            .collect();
        let rust_iso = run_native_flushed(&intersample, 1, hot_profile);
        let ff_iso = run_ffmpeg_flushed(&intersample, 1, hot_profile);
        let (rust_iso_lufs, rust_tp) = measure_ebur128(&rust_iso, 1);
        let (ff_iso_lufs, ff_tp) = measure_ebur128(&ff_iso, 1);
        assert!(
            rust_tp <= -1.5,
            "expected rust true peak <= -1.5 dBTP on hot 12kHz intersample test, got {rust_tp:.3} (ffmpeg={ff_tp:.3})"
        );
        assert!(
            (rust_iso_lufs - ff_iso_lufs).abs() < 0.15,
            "hot 12kHz LUFS differed: rust={rust_iso_lufs:.2}, ffmpeg={ff_iso_lufs:.2}"
        );

        let mut nyquist_burst = vec![0.0_f32; 48_000];
        let pattern = [
            1.0_f32, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, -1.0, -1.0, -1.0, 1.0, -1.0,
            1.0,
        ];
        for (i, &val) in pattern.iter().enumerate() {
            nyquist_burst[20_000 + i] = 0.5 * val;
        }
        let rust_burst = run_native_flushed(&nyquist_burst, 1, VoiceProfile::default());
        let (_, burst_tp) = measure_ebur128(&rust_burst, 1);
        assert!(
            burst_tp <= -1.5,
            "nyquist phase-reversing burst exceeded -1.5 dBTP ceiling: {burst_tp:.3} dBTP"
        );

        let mut threshold_burst = vec![0.0_f32; 48_000];
        let pattern2 = [
            -1.0_f32, 1.0, -1.0, 1.0, 1.0, 1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0,
            -1.0,
        ];
        for (i, &val) in pattern2.iter().enumerate() {
            threshold_burst[20_000 + i] = 0.2709 * val;
        }
        let rust_burst2 = run_native_flushed(
            &threshold_burst,
            1,
            VoiceProfile {
                gain_db: 0.0,
                makeup_db: 6.0206,
            },
        );
        let (_, burst2_tp) = measure_ebur128(&rust_burst2, 1);
        assert!(
            burst2_tp <= -1.5,
            "threshold burst exceeded -1.5 dBTP ceiling: {burst2_tp:.3} dBTP"
        );

        let mut start_burst = vec![0.0_f32; 48_000];
        let pattern3 = [
            -1.0_f32, 1.0, -1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, 1.0,
        ];
        for (i, &val) in pattern3.iter().enumerate() {
            start_burst[i] = 0.33 * val;
        }
        let rust_burst3 = run_native_flushed(
            &start_burst,
            1,
            VoiceProfile {
                gain_db: 0.0,
                makeup_db: 6.0,
            },
        );
        let (_, burst3_tp) = measure_ebur128(&rust_burst3, 1);
        assert!(
            burst3_tp <= -1.5,
            "start-of-stream burst exceeded -1.5 dBTP ceiling: {burst3_tp:.3} dBTP"
        );

        let loud_profile = VoiceProfile {
            gain_db: 18.0,
            makeup_db: 6.0,
        };
        let mut loud_hf_burst = vec![0.0_f32; 48_000];
        for (i, &val) in pattern.iter().enumerate() {
            loud_hf_burst[20_000 + i] = 0.8 * val;
        }
        let rust_loud_hf = run_native_flushed(&loud_hf_burst, 1, loud_profile);
        let (_, loud_hf_tp) = measure_ebur128(&rust_loud_hf, 1);
        assert!(
            loud_hf_tp <= -1.5,
            "loud high-frequency burst exceeded -1.5 dBTP ceiling: {loud_hf_tp:.3} dBTP"
        );

        let mut exp_hf_ramp = vec![0.0_f32; 48_000];
        for i in 0..40 {
            let sign = if i % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            exp_hf_ramp[20_000 + i] = 0.05 * 1.15_f32.powi(i as i32) * sign;
        }
        let rust_exp_hf = run_native_flushed(&exp_hf_ramp, 1, loud_profile);
        let (_, exp_hf_tp) = measure_ebur128(&rust_exp_hf, 1);
        assert!(
            exp_hf_tp <= -1.5,
            "exponential high-frequency ramp exceeded -1.5 dBTP ceiling: {exp_hf_tp:.3} dBTP"
        );

        let mut loud_start_stereo = vec![0.0_f32; 48_000 * 2];
        for (i, &val) in pattern3.iter().enumerate() {
            loud_start_stereo[i * 2] = 0.9 * val;
            loud_start_stereo[i * 2 + 1] = -0.6 * val;
        }
        let rust_loud_start = run_native_flushed(&loud_start_stereo, 2, loud_profile);
        let (_, loud_start_tp) = measure_ebur128(&rust_loud_start, 2);
        assert!(
            loud_start_tp <= -1.5,
            "loud stereo start-of-stream burst exceeded -1.5 dBTP ceiling: {loud_start_tp:.3} dBTP"
        );

        let mut chirp = vec![0.0_f32; 48_000];
        let mut phase = 0.0_f64;
        for (i, sample) in chirp.iter_mut().enumerate() {
            let freq = 6_000.0 + 17_900.0 * (i as f64 / 48_000.0);
            phase += std::f64::consts::TAU * freq / 48_000.0;
            *sample = (0.9 * phase.sin()) as f32;
        }
        let rust_chirp = run_native_flushed(&chirp, 1, loud_profile);
        let (_, chirp_tp) = measure_ebur128(&rust_chirp, 1);
        assert!(
            chirp_tp <= -1.5,
            "loud high-frequency chirp exceeded -1.5 dBTP ceiling: {chirp_tp:.3} dBTP"
        );

        for profile in [
            VoiceProfile {
                gain_db: 12.0,
                makeup_db: 2.0,
            },
            VoiceProfile {
                gain_db: 18.0,
                makeup_db: 4.0,
            },
        ] {
            for channels in [1u16, 2] {
                let speech = test_speech_like_signal(96_000, channels);
                let rust_vec = run_native_flushed(&speech, channels, profile);
                let ff_vec = run_ffmpeg_flushed(&speech, channels, profile);
                let (rust_lufs, rust_tp) = measure_ebur128(&rust_vec, channels);
                let (ff_lufs, ff_tp) = measure_ebur128(&ff_vec, channels);
                assert!(
                    (rust_lufs - ff_lufs).abs() < 0.2,
                    "channels={channels} profile={profile:?}: LUFS differed: rust={rust_lufs:.2}, ffmpeg={ff_lufs:.2}"
                );
                assert!(
                    rust_tp <= -1.5,
                    "channels={channels} profile={profile:?}: true peak {rust_tp:.2} dBTP exceeded ceiling (ffmpeg={ff_tp:.2})"
                );
            }
        }
    }

    #[test]
    fn dry_broadband_mix_stays_below_ceiling_at_32x() {
        ffmpeg::init().unwrap();
        let mut seed = 42_u32;
        let frames = 48_000;
        let profile = VoiceProfile {
            gain_db: 18.0,
            makeup_db: 6.0,
        };
        for channels in [1, 2] {
            let source = crate::VoiceAudio {
                samples: (0..frames * usize::from(channels))
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        seed as i32 as f32 / i32::MAX as f32
                    })
                    .collect(),
                channels,
                start: 0,
                total_samples: frames,
            };
            let mut enhancer = crate::VoiceEnhancer::with_settings(channels, 0.0, profile);
            let output = enhancer.render(&source, 0, frames);
            let mut meter = VoiceFilter::new(channels, "aresample=1536000,asetrate=48000").unwrap();
            let mut oversampled = VecDeque::new();
            meter.process(output.samples(), &mut oversampled).unwrap();
            meter.flush_samples(&mut oversampled).unwrap();
            assert_eq!(oversampled.len(), output.samples().len() * 32);
            let peak = oversampled
                .into_iter()
                .map(f32::abs)
                .fold(0.0_f32, f32::max);
            let dbtp = 20.0 * peak.log10();
            assert!(
                (-1.7..=-1.5).contains(&dbtp),
                "channels={channels}: {dbtp} dBTP"
            );
        }
    }

    #[test]
    fn limiter_handles_double_transients_release_stereo_link_and_extreme_inputs() {
        let mut mono = vec![0.0_f32; 12_000];
        mono[1_000] = 1.5;
        mono[1_050] = 3.0;
        mono[1_120] = 1.2;
        mono[8_000] = 0.1;
        let out = run_native_flushed(&mono, 1, VoiceProfile::default());
        assert!(
            out.iter()
                .all(|v| v.is_finite() && v.abs() <= LIMITER_LIMIT_F32 + 1e-4)
        );
        assert!(
            (out[8_000] - 0.1).abs() < 1e-3,
            "expected gain to recover after release, got {}",
            out[8_000]
        );

        let mut stereo = vec![0.0_f32; 4_000 * 2];
        stereo[1_000 * 2] = 2.0;
        stereo[1_000 * 2 + 1] = 0.5;
        let stereo_out = run_native_flushed(&stereo, 2, VoiceProfile::default());
        let ratio_l = stereo_out[1_000 * 2] / 2.0;
        let ratio_r = stereo_out[1_000 * 2 + 1] / 0.5;
        assert!(
            (ratio_l - ratio_r).abs() < 1e-5,
            "stereo channels must share attenuation: L={ratio_l}, R={ratio_r}"
        );
        assert!(stereo_out[1_000 * 2].abs() <= LIMITER_LIMIT_F32 + 1e-4);

        let extreme_profile = VoiceProfile {
            gain_db: 10_000.0,
            makeup_db: 10_000.0,
        };
        let mut extreme = VoiceLeveler::new(2, extreme_profile);
        let mut q = VecDeque::new();
        extreme.process(&[], &mut q);
        assert!(q.is_empty());
        let nasty = [
            0.0,
            f32::MAX,
            -f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.25,
        ];
        extreme.process(&nasty, &mut q);
        extreme.process(&vec![0.0; 1_024], &mut q);
        assert!(q.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn fir_phases_have_unit_dc_gain_fractional_delay_and_valid_skip_bound() {
        for phase in 0..FIR_OVERSAMPLE {
            let taps = FIR_COEFFICIENTS.iter().map(|row| row[phase]);
            let sum = taps.clone().sum::<f32>();
            let l1 = taps.clone().map(f32::abs).sum::<f32>();
            assert!((sum - 1.0).abs() < 1e-5);
            assert!(FIR_SKIP_THRESHOLD * FIR_INTERSAMPLE_HEADROOM * l1 < LIMITER_LIMIT_F32);
            let omega = std::f64::consts::TAU * 1_000.0 / SAMPLE_RATE;
            let eval: f64 = taps
                .enumerate()
                .map(|(k, h)| (omega * (k as f64 - FIR_CENTER as f64)).cos() * f64::from(h))
                .sum();
            let expected = (omega * phase as f64 / FIR_OVERSAMPLE as f64).cos();
            assert!(
                (eval - expected).abs() < 1e-4,
                "phase {phase} fractional delay error: {eval} vs {expected}"
            );
        }
    }
}
