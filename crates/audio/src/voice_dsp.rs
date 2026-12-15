use std::{collections::VecDeque, f64::consts::PI, sync::LazyLock};

const SAMPLE_RATE: f64 = 48_000.0;
const OVERSAMPLE_RATE: f64 = SAMPLE_RATE * 4.0;
const LIMIT: f64 = 0.841395;
const LIMITER_RELEASE_MS: f64 = 80.0;

const UP_TAPS: usize = 32;
const UP_CENTER: f64 = 15.0;
const UP_FUTURE: usize = 16;
const UP_RING: usize = 128;
const UP_MASK: usize = UP_RING - 1;

const DOWN_TAPS: usize = 132;
const DOWN_CENTER: i64 = 65;
const DOWN_FUTURE: i64 = DOWN_CENTER + 2;
const DOWN_RING: usize = 256;
const DOWN_MASK: usize = DOWN_RING - 1;

const KAISER_BETA: f64 = 9.0;
const SWR_CUTOFF: f64 = 0.97;

const LIMITER_FRAMES: usize = 960;
const MAX_SCHEDULE: usize = LIMITER_FRAMES * 2;

struct ResampleCoefficients {
    up: [[f32; UP_TAPS]; 4],
    down: [f64; DOWN_TAPS],
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x * 0.5;
    for k in 1..64 {
        term *= (half / k as f64) * (half / k as f64);
        sum += term;
        if term <= sum * 1e-17 {
            break;
        }
    }
    sum
}

fn kaiser_window(distance: f64, taps: usize) -> f64 {
    let w = 2.0 * distance / taps as f64;
    let inside = (1.0 - w * w).max(0.0);
    bessel_i0(KAISER_BETA * inside.sqrt())
}

// Matches the filter shapes swr selects for aresample=192000 and aresample=48000
// with its default Kaiser window (beta 9) and 0.97 cutoff.
fn build_resample_coefficients() -> ResampleCoefficients {
    let mut up = [[0.0_f32; UP_TAPS]; 4];
    let mut up_f64 = [[0.0_f64; UP_TAPS]; 4];
    for (phase, row) in up_f64.iter_mut().enumerate() {
        for (index, tap) in row.iter_mut().enumerate() {
            let distance = index as f64 - UP_CENTER - phase as f64 / 4.0;
            let sinc = if distance == 0.0 {
                1.0
            } else {
                let x = PI * distance;
                x.sin() / x
            };
            *tap = sinc * kaiser_window(distance, UP_TAPS);
        }
    }
    let up_norm: f64 = up_f64[0].iter().sum();
    for (phase, row) in up_f64.iter().enumerate() {
        for (index, &tap) in row.iter().enumerate() {
            up[phase][index] = (tap / up_norm) as f32;
        }
    }

    let factor = SWR_CUTOFF * 0.25;
    let mut down = [0.0_f64; DOWN_TAPS];
    let mut norm = 0.0;
    for (index, tap) in down.iter_mut().enumerate() {
        let distance = index as f64 - DOWN_CENTER as f64;
        let x = PI * distance * factor;
        let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
        *tap = sinc * kaiser_window(distance, DOWN_TAPS);
        norm += *tap;
    }
    let down = down.map(|tap| tap / norm);
    ResampleCoefficients { up, down }
}

static RESAMPLE: LazyLock<ResampleCoefficients> = LazyLock::new(build_resample_coefficients);

#[cfg(target_arch = "aarch64")]
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let len = a.len().min(b.len());
    let mut index = 0usize;
    let mut sum0 = unsafe { vdupq_n_f32(0.0) };
    let mut sum1 = unsafe { vdupq_n_f32(0.0) };
    while index + 8 <= len {
        unsafe {
            let x0 = vld1q_f32(a.as_ptr().add(index));
            let y0 = vld1q_f32(b.as_ptr().add(index));
            let x1 = vld1q_f32(a.as_ptr().add(index + 4));
            let y1 = vld1q_f32(b.as_ptr().add(index + 4));
            sum0 = vfmaq_f32(sum0, x0, y0);
            sum1 = vfmaq_f32(sum1, x1, y1);
        }
        index += 8;
    }
    if index + 4 <= len {
        unsafe {
            let x0 = vld1q_f32(a.as_ptr().add(index));
            let y0 = vld1q_f32(b.as_ptr().add(index));
            sum0 = vfmaq_f32(sum0, x0, y0);
        }
        index += 4;
    }
    let mut total = unsafe { vaddvq_f32(vaddq_f32(sum0, sum1)) };
    for (&x, &y) in a[index..len].iter().zip(&b[index..len]) {
        total += x * y;
    }
    total
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    use std::arch::aarch64::*;
    let len = a.len().min(b.len());
    let mut index = 0usize;
    let mut sum0 = unsafe { vdupq_n_f64(0.0) };
    let mut sum1 = unsafe { vdupq_n_f64(0.0) };
    while index + 4 <= len {
        unsafe {
            let x0 = vld1q_f64(a.as_ptr().add(index));
            let y0 = vld1q_f64(b.as_ptr().add(index));
            let x1 = vld1q_f64(a.as_ptr().add(index + 2));
            let y1 = vld1q_f64(b.as_ptr().add(index + 2));
            sum0 = vfmaq_f64(sum0, x0, y0);
            sum1 = vfmaq_f64(sum1, x1, y1);
        }
        index += 4;
    }
    if index + 2 <= len {
        unsafe {
            let x0 = vld1q_f64(a.as_ptr().add(index));
            let y0 = vld1q_f64(b.as_ptr().add(index));
            sum0 = vfmaq_f64(sum0, x0, y0);
        }
        index += 2;
    }
    let mut total = unsafe { vaddvq_f64(vaddq_f64(sum0, sum1)) };
    for (&x, &y) in a[index..len].iter().zip(&b[index..len]) {
        total += x * y;
    }
    total
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(&x, &y)| x * y).sum()
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len().min(b.len());
    let vector = len & !7;
    let a_chunks = a[..vector].chunks_exact(4);
    let b_chunks = b[..vector].chunks_exact(4);
    let mut acc0 = 0.0_f32;
    let mut acc1 = 0.0_f32;
    let mut acc2 = 0.0_f32;
    let mut acc3 = 0.0_f32;
    for (x, y) in a_chunks.zip(b_chunks) {
        acc0 += x[0] * y[0];
        acc1 += x[1] * y[1];
        acc2 += x[2] * y[2];
        acc3 += x[3] * y[3];
    }
    let mut tail = 0.0_f32;
    for (&x, &y) in a[vector..len].iter().zip(&b[vector..len]) {
        tail += x * y;
    }
    (acc0 + acc1) + (acc2 + acc3) + tail
}

// Mirrors FFmpeg acompressor (ratio 2, attack 15 ms, release 180 ms, knee 2.828,
// RMS detection, average channel link) from the Studio Sound reference chain.
pub(crate) struct Compressor {
    thres: f64,
    ratio: f64,
    knee_start: f64,
    knee_stop: f64,
    adj_knee_start: f64,
    compressed_knee_stop: f64,
    attack_coeff: f64,
    release_coeff: f64,
    lin_slope: f64,
}

impl Compressor {
    pub(crate) fn new(channels: usize) -> Self {
        let threshold = if channels == 1 {
            0.125 * std::f64::consts::SQRT_2
        } else {
            0.125
        };
        let ratio: f64 = 2.0;
        let knee: f64 = 2.828;
        let thres = threshold.ln();
        let lin_knee_start = threshold / knee.sqrt();
        let lin_knee_stop = threshold * knee.sqrt();
        let knee_start = lin_knee_start.ln();
        let knee_stop = lin_knee_stop.ln();
        Self {
            thres,
            ratio,
            knee_start,
            knee_stop,
            adj_knee_start: lin_knee_start * lin_knee_start,
            compressed_knee_stop: (knee_stop - thres) / ratio + thres,
            attack_coeff: (1.0 / (15.0 * SAMPLE_RATE / 4000.0)).min(1.0),
            release_coeff: (1.0 / (180.0 * SAMPLE_RATE / 4000.0)).min(1.0),
            lin_slope: 0.0,
        }
    }

    fn hermite(x: f64, x0: f64, x1: f64, p0: f64, p1: f64, m0: f64, m1: f64) -> f64 {
        let width = x1 - x0;
        let t = (x - x0) / width;
        let m0 = m0 * width;
        let m1 = m1 * width;
        let t2 = t * t;
        let t3 = t2 * t;
        let ct2 = -3.0 * p0 - 2.0 * m0 + 3.0 * p1 - m1;
        let ct3 = 2.0 * p0 + m0 - 2.0 * p1 + m1;
        ct3 * t3 + ct2 * t2 + m0 * t + p0
    }

    fn output_gain(&self, lin_slope: f64) -> f64 {
        let slope = lin_slope.ln() * 0.5;
        let delta = 1.0 / self.ratio;
        let mut gain = (slope - self.thres) / self.ratio + self.thres;
        if slope < self.knee_stop {
            gain = Self::hermite(
                slope,
                self.knee_start,
                self.knee_stop,
                self.knee_start,
                self.compressed_knee_stop,
                1.0,
                delta,
            );
        }
        (gain - slope).exp()
    }

    pub(crate) fn process_frame(&mut self, frame: &mut [f64]) {
        let mut abs_sample = 0.0;
        for sample in frame.iter() {
            abs_sample += sample.abs();
        }
        abs_sample /= frame.len() as f64;
        abs_sample *= abs_sample;
        let coeff = if abs_sample > self.lin_slope {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.lin_slope += (abs_sample - self.lin_slope) * coeff;
        let mut gain = 1.0;
        if self.lin_slope > 0.0 && self.lin_slope > self.adj_knee_start {
            gain = self.output_gain(self.lin_slope);
        }
        for sample in frame.iter_mut() {
            *sample *= gain;
        }
    }
}

// Mirrors FFmpeg alimiter at 192 kHz (limit 0.841395, attack 5 ms, release 80 ms,
// level=false, latency=true) including its lookahead gain scheduler and 959-frame trim.
struct Limiter<const CH: usize> {
    buffer: [[f64; CH]; LIMITER_FRAMES],
    nextpos: [i32; MAX_SCHEDULE],
    nextdelta: [f64; MAX_SCHEDULE],
    pos: usize,
    delta: f64,
    att: f64,
    nextiter: usize,
    nextlen: usize,
    release_coeff: f64,
    trim_remaining: usize,
}

impl<const CH: usize> Limiter<CH> {
    fn new() -> Self {
        Self {
            buffer: [[0.0; CH]; LIMITER_FRAMES],
            nextpos: [-1; MAX_SCHEDULE],
            nextdelta: [0.0; MAX_SCHEDULE],
            pos: 0,
            delta: 0.0,
            att: 1.0,
            nextiter: 0,
            nextlen: 0,
            release_coeff: OVERSAMPLE_RATE * LIMITER_RELEASE_MS / 1000.0,
            trim_remaining: LIMITER_FRAMES - 1,
        }
    }

    #[inline]
    fn process_frame(&mut self, input: &[f64; CH], output: &mut [f64; CH]) -> bool {
        let schedule_len = LIMITER_FRAMES * CH;
        let limit = LIMIT;
        let mut peak = 0.0_f64;
        let buf = &mut self.buffer[self.pos];
        for (slot, &sample) in buf.iter_mut().zip(input) {
            *slot = sample;
            peak = peak.max(sample.abs());
        }
        if peak > limit {
            let target = limit / peak;
            let patt = target.min(1.0);
            let rdelta = (1.0 - patt) / self.release_coeff;
            let delta = (target - self.att) / LIMITER_FRAMES as f64;
            if delta < self.delta {
                self.delta = delta;
                self.nextpos[0] = self.pos as i32;
                self.nextpos[1] = -1;
                self.nextdelta[0] = rdelta;
                self.nextlen = 1;
                self.nextiter = 0;
            } else {
                let mut found = None;
                for i in self.nextiter..self.nextiter + self.nextlen {
                    let mut j = i;
                    if j >= schedule_len {
                        j -= schedule_len;
                    }
                    let scheduled = self.nextpos[j];
                    if scheduled >= 0 {
                        let position = scheduled as usize;
                        let mut ppeak = 0.0_f64;
                        for sample in &self.buffer[position] {
                            ppeak = ppeak.max(sample.abs());
                        }
                        let distance = (LIMITER_FRAMES + self.pos - position) % LIMITER_FRAMES;
                        let pdelta = (target - limit / ppeak) / distance as f64;
                        if pdelta < self.nextdelta[j] {
                            self.nextdelta[j] = pdelta;
                            found = Some(i);
                            break;
                        }
                    }
                }
                if let Some(index) = found {
                    self.nextlen = index - self.nextiter + 1;
                    let slot = (self.nextiter + self.nextlen) % schedule_len;
                    self.nextpos[slot] = self.pos as i32;
                    self.nextdelta[slot] = rdelta;
                    let next_slot = (self.nextiter + self.nextlen + 1) % schedule_len;
                    self.nextpos[next_slot] = -1;
                    self.nextlen += 1;
                }
            }
        }

        let out_index = if self.pos + 1 == LIMITER_FRAMES {
            0
        } else {
            self.pos + 1
        };
        let mut out_peak = 0.0_f64;
        let out_buf = &self.buffer[out_index];
        for (slot, &sample) in output.iter_mut().zip(out_buf) {
            *slot = sample;
            out_peak = out_peak.max(sample.abs());
        }
        self.att += self.delta;
        for (slot, &sample) in output.iter_mut().zip(out_buf) {
            *slot = sample * self.att;
        }
        if out_index as i32 == self.nextpos[self.nextiter] {
            self.delta = self.nextdelta[self.nextiter];
            self.att = limit / out_peak;
            self.nextlen -= 1;
            self.nextpos[self.nextiter] = -1;
            self.nextiter = (self.nextiter + 1) % schedule_len;
        }
        if self.att > 1.0 {
            self.att = 1.0;
            self.delta = 0.0;
            self.nextiter = 0;
            self.nextlen = 0;
            self.nextpos[0] = -1;
        }
        if self.att <= 0.0 {
            self.att = 0.000_000_000_000_1;
            self.delta = (1.0 - self.att) / self.release_coeff;
        }
        if self.att != 1.0 && 1.0 - self.att < 1e-13 {
            self.att = 1.0;
        }
        if self.delta != 0.0 && self.delta.abs() < 1e-14 {
            self.delta = 0.0;
        }
        for slot in output.iter_mut() {
            *slot = slot.clamp(-limit, limit);
        }
        self.pos = out_index;
        if self.trim_remaining > 0 {
            self.trim_remaining -= 1;
            false
        } else {
            true
        }
    }
}

struct NativeVoiceFilterImpl<const CH: usize> {
    gain_in: f32,
    gain_out: f32,
    compressor: Compressor,
    limiter: Limiter<CH>,
    up_ring: [[f32; UP_RING]; CH],
    in_received: usize,
    next_up_frame: usize,
    down_ring: [[f64; DOWN_RING]; CH],
    hr_received: usize,
    next_down_frame: usize,
    scratch: Vec<f32>,
}

impl<const CH: usize> NativeVoiceFilterImpl<CH> {
    fn new(gain_db: f32, makeup_db: f32) -> Self {
        Self {
            gain_in: 10.0_f64.powf(f64::from(gain_db) / 20.0) as f32,
            gain_out: 10.0_f64.powf(f64::from(makeup_db) / 20.0) as f32,
            compressor: Compressor::new(CH),
            limiter: Limiter::new(),
            up_ring: [[0.0; UP_RING]; CH],
            in_received: 0,
            next_up_frame: 0,
            down_ring: [[0.0; DOWN_RING]; CH],
            hr_received: 0,
            next_down_frame: 0,
            scratch: Vec::new(),
        }
    }

    fn process(&mut self, samples: &[f32], output: &mut VecDeque<f32>) {
        let coeffs = &*RESAMPLE;
        self.scratch.clear();
        for input in samples.as_chunks::<CH>().0 {
            let mut frame = [0.0_f64; CH];
            for (slot, &sample) in frame.iter_mut().zip(input) {
                *slot = f64::from(sample * self.gain_in);
            }
            self.compressor.process_frame(&mut frame);
            let ring_pos = self.in_received & UP_MASK;
            for (ring, slot) in self.up_ring.iter_mut().zip(frame.iter()) {
                ring[ring_pos] = (*slot as f32) * self.gain_out;
            }
            self.in_received += 1;
            while self.next_up_frame + UP_FUTURE < self.in_received {
                let n = self.next_up_frame;
                let base = (n as isize - UP_CENTER as isize) as usize;
                for (phase_index, row) in coeffs.up.iter().enumerate() {
                    let mut high_rate = [0.0_f64; CH];
                    if phase_index == 0 {
                        let position = n & UP_MASK;
                        for (slot, ring) in high_rate.iter_mut().zip(&self.up_ring) {
                            *slot = f64::from(ring[position]);
                        }
                    } else {
                        let start = base & UP_MASK;
                        let first = (UP_RING - start).min(UP_TAPS);
                        for (slot, ring) in high_rate.iter_mut().zip(&self.up_ring) {
                            let mut acc = dot(&ring[start..start + first], &row[..first]);
                            if first < UP_TAPS {
                                acc += dot(&ring[..UP_TAPS - first], &row[first..]);
                            }
                            *slot = f64::from(acc);
                        }
                    }
                    let mut aligned = [0.0_f64; CH];
                    if self.limiter.process_frame(&high_rate, &mut aligned) {
                        let hr_pos = self.hr_received & DOWN_MASK;
                        for (ring, &sample) in self.down_ring.iter_mut().zip(&aligned) {
                            ring[hr_pos] = sample;
                        }
                        self.hr_received += 1;
                        while self.hr_received as i64
                            >= self.next_down_frame as i64 * 4 + DOWN_FUTURE
                        {
                            let base = self.next_down_frame as i64 * 4 - DOWN_CENTER;
                            let start = (base as usize) & DOWN_MASK;
                            let first = (DOWN_RING - start).min(DOWN_TAPS);
                            for ring in &self.down_ring {
                                let mut acc =
                                    dot_f64(&ring[start..start + first], &coeffs.down[..first]);
                                if first < DOWN_TAPS {
                                    acc +=
                                        dot_f64(&ring[..DOWN_TAPS - first], &coeffs.down[first..]);
                                }
                                self.scratch.push(acc as f32);
                            }
                            self.next_down_frame += 1;
                        }
                    }
                }
                self.next_up_frame += 1;
            }
        }
        output.extend(self.scratch.iter().copied());
    }
}

enum FilterInner {
    Mono(Box<NativeVoiceFilterImpl<1>>),
    Stereo(Box<NativeVoiceFilterImpl<2>>),
}

pub(crate) struct NativeVoiceFilter {
    inner: FilterInner,
}

impl NativeVoiceFilter {
    pub(crate) fn new(channels: u16, gain_db: f32, makeup_db: f32) -> Self {
        let inner = match channels {
            1 => FilterInner::Mono(Box::new(NativeVoiceFilterImpl::new(gain_db, makeup_db))),
            _ => FilterInner::Stereo(Box::new(NativeVoiceFilterImpl::new(gain_db, makeup_db))),
        };
        Self { inner }
    }

    pub(crate) fn process(&mut self, samples: &[f32], output: &mut VecDeque<f32>) {
        match &mut self.inner {
            FilterInner::Mono(filter) => filter.process(samples, output),
            FilterInner::Stereo(filter) => filter.process(samples, output),
        }
    }
}

const ABS_THRES: f64 = -70.0;
const HIST_GRAIN: usize = 100;
const HIST_SIZE: usize = 8001;
const BLOCK_SAMPLES: usize = 4_800;

struct WeightingState {
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
}

// Mirrors FFmpeg ebur128 integrated loudness: K-weighting, 400 ms windows stepped
// every 100 ms, -70 LUFS absolute gate and -10 LU relative gate over the histogram.
pub(crate) struct LoudnessMeter {
    channels: usize,
    pre_b: [f64; 3],
    pre_a: [f64; 3],
    rlb_b: [f64; 3],
    rlb_a: [f64; 3],
    states: Vec<WeightingState>,
    cache: Vec<Vec<f64>>,
    sum: Vec<f64>,
    cache_pos: usize,
    filled: bool,
    sample_count: usize,
    histogram: Vec<u64>,
    sum_kept: f64,
    nb_kept: u64,
    integrated: f64,
    updated: bool,
}

static HIST_ENERGY: LazyLock<[f64; HIST_SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let loudness = index as f64 / HIST_GRAIN as f64 + ABS_THRES;
        10.0_f64.powf((loudness + 0.691) / 10.0)
    })
});

impl LoudnessMeter {
    pub(crate) fn new(channels: usize) -> Self {
        let channels = channels.clamp(1, 2);
        let f0 = 1_681.974_450_955_533;
        let gain = 3.999_843_853_973_347;
        let q = 0.707_175_236_955_419_6;
        let k = (PI * f0 / SAMPLE_RATE).tan();
        let vh = 10.0_f64.powf(gain / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        let pre_b = [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ];
        let pre_a = [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let k = (PI * f0 / SAMPLE_RATE).tan();
        let rlb_a1 = 2.0 * (k * k - 1.0) / (1.0 + k / q + k * k);
        let rlb_a2 = (1.0 - k / q + k * k) / (1.0 + k / q + k * k);
        let cache_size = (48_000 * 4) / 10;
        Self {
            channels,
            pre_b,
            pre_a,
            rlb_b: [1.0, -2.0, 1.0],
            rlb_a: [1.0, rlb_a1, rlb_a2],
            states: (0..channels)
                .map(|_| WeightingState {
                    x: [0.0; 3],
                    y: [0.0; 3],
                    z: [0.0; 3],
                })
                .collect(),
            cache: vec![vec![0.0; cache_size]; channels],
            sum: vec![0.0; channels],
            cache_pos: 0,
            filled: false,
            sample_count: 0,
            histogram: vec![0; HIST_SIZE],
            sum_kept: 0.0,
            nb_kept: 0,
            integrated: ABS_THRES,
            updated: false,
        }
    }

    pub(crate) fn process(&mut self, samples: &[f32]) {
        let channels = self.channels;
        let cache_size = (48_000 * 4) / 10;
        for frame_samples in samples.chunks_exact(channels) {
            let bin_pos = self.cache_pos;
            let next_pos = bin_pos + 1;
            if next_pos == cache_size {
                self.filled = true;
                self.cache_pos = 0;
            } else {
                self.cache_pos = next_pos;
            }
            for (((state, cache), sum), &input) in self
                .states
                .iter_mut()
                .zip(self.cache.iter_mut())
                .zip(self.sum.iter_mut())
                .zip(frame_samples)
            {
                let input = f64::from(input);
                state.x = [input, state.x[0], state.x[1]];
                let pre = state.x[0] * self.pre_b[0]
                    + state.x[1] * self.pre_b[1]
                    + state.x[2] * self.pre_b[2]
                    - state.y[0] * self.pre_a[1]
                    - state.y[1] * self.pre_a[2];
                state.y = [pre, state.y[0], state.y[1]];
                let rlb = state.y[0] * self.rlb_b[0]
                    + state.y[1] * self.rlb_b[1]
                    + state.y[2] * self.rlb_b[2]
                    - state.z[0] * self.rlb_a[1]
                    - state.z[1] * self.rlb_a[2];
                state.z = [rlb, state.z[0], state.z[1]];
                let bin = rlb * rlb;
                *sum += bin - cache[bin_pos];
                cache[bin_pos] = bin;
            }
            self.sample_count += 1;
            if self.sample_count == BLOCK_SAMPLES {
                self.sample_count = 0;
                self.integrate_block();
            }
        }
    }

    fn integrate_block(&mut self) {
        self.updated = true;
        if !self.filled {
            return;
        }
        let mut power = 1e-12;
        for sum in &self.sum {
            power += *sum;
        }
        power /= (48_000usize * 4 / 10) as f64;
        let loudness = -0.691 + 10.0 * power.log10();
        if loudness < ABS_THRES {
            return;
        }
        let bin = (((loudness - ABS_THRES) * HIST_GRAIN as f64) as isize)
            .clamp(0, HIST_SIZE as isize - 1) as usize;
        self.histogram[bin] += 1;
        self.sum_kept += power;
        self.nb_kept += 1;
        let mut relative = self.sum_kept / self.nb_kept as f64;
        if relative == 0.0 {
            relative = 1e-12;
        }
        let relative_loudness = -0.691 + 10.0 * relative.log10() - 10.0;
        let gate = (((relative_loudness - ABS_THRES) * HIST_GRAIN as f64) as isize)
            .clamp(0, HIST_SIZE as isize - 1) as usize;
        let mut count = 0u64;
        let mut energy = 0.0;
        for (index, &entries) in self.histogram.iter().enumerate().skip(gate) {
            if entries > 0 {
                count += entries;
                energy += entries as f64 * HIST_ENERGY[index];
            }
        }
        if count > 0 {
            self.integrated = -0.691 + 10.0 * (energy / count as f64).log10();
        }
    }

    pub(crate) fn integrated(&self) -> Option<f32> {
        self.updated.then_some(self.integrated as f32)
    }
}
