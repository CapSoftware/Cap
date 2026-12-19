//! Pitch-preserving time stretch for the editor preview (WSOLA).
//!
//! Each output hop overlap-adds one Hann window of input. The window's input
//! position advances by `hop * speed`, nudged within a small search radius to
//! wherever the input best continues the previous window, so periodic sounds
//! (voices, tones) keep their phase and pitch while the tempo changes.
//!
//! The stretcher pulls input sequentially and keeps no allocation on the
//! audio thread. At 1x it steps aside entirely: when the speed returns to 1x
//! it drains the remainder of its window exactly (a Hann window's falling half
//! plus the next window's rising half sum to the input) and then hands the
//! source back to the caller untouched, so 1x output stays the source itself.

pub(crate) trait StretchSource {
    fn read_frame(&self) -> usize;
    fn read(&mut self, out: &mut [f32]);
}

const HOP_SECS: f64 = 0.015;
const SEARCH_SECS: f64 = 0.012;
const COARSE: usize = 4;
const MIN_SPEED: f64 = 0.25;
const MAX_SPEED: f64 = 4.0;
const SILENT_ENERGY: f64 = 1e-10;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Idle,
    Stretching,
    Passthrough(usize),
}

pub(crate) struct PreviewStretcher {
    channels: usize,
    hop: usize,
    frame_len: usize,
    radius: usize,
    window: Box<[f32]>,
    input: Box<[f32]>,
    capacity: usize,
    head: usize,
    input_start: usize,
    input_frames: usize,
    accumulator: Box<[f32]>,
    output: Box<[f32]>,
    output_read: usize,
    output_frames: usize,
    chunk_position: f64,
    chunk_speed: f64,
    nominal: f64,
    template: Option<usize>,
    prime: bool,
    chunk_before_seek: bool,
    mode: Mode,
    mono: Box<[f32]>,
    template_mono: Box<[f32]>,
    coarse: Box<[f32]>,
    coarse_template: Box<[f32]>,
    channel_signs: Box<[f32]>,
}

impl PreviewStretcher {
    pub(crate) fn new(sample_rate: u32, channels: usize) -> Self {
        let channels = channels.max(1);
        let rate = f64::from(sample_rate.max(1));
        let hop = ((rate * HOP_SECS).round() as usize).max(16);
        let frame_len = hop * 2;
        let radius = ((rate * SEARCH_SECS).round() as usize).max(COARSE);
        let capacity = 3 * frame_len + 2 * radius + 64;
        let window = (0..frame_len)
            .map(|n| {
                let phase = std::f64::consts::TAU * n as f64 / frame_len as f64;
                (0.5 - 0.5 * phase.cos()) as f32
            })
            .collect();
        let search_len = 2 * radius + frame_len;
        Self {
            channels,
            hop,
            frame_len,
            radius,
            window,
            input: vec![0.0; capacity * channels].into_boxed_slice(),
            capacity,
            head: 0,
            input_start: 0,
            input_frames: 0,
            accumulator: vec![0.0; frame_len * channels].into_boxed_slice(),
            output: vec![0.0; hop * channels].into_boxed_slice(),
            output_read: 0,
            output_frames: 0,
            chunk_position: 0.0,
            chunk_speed: 1.0,
            nominal: 0.0,
            template: None,
            prime: false,
            chunk_before_seek: false,
            mode: Mode::Idle,
            mono: vec![0.0; search_len].into_boxed_slice(),
            template_mono: vec![0.0; frame_len].into_boxed_slice(),
            coarse: vec![0.0; search_len / COARSE + 1].into_boxed_slice(),
            coarse_template: vec![0.0; frame_len / COARSE].into_boxed_slice(),
            channel_signs: vec![1.0; channels].into_boxed_slice(),
        }
    }

    pub(crate) fn initial_input_samples(&self, output_samples: usize, speed: f64) -> usize {
        if speed == 1.0 {
            return output_samples;
        }
        let last_hop = (output_samples / self.channels).saturating_sub(1) / self.hop;
        let offset = (last_hop * self.hop) as f64 * speed.max(1.0);
        (offset.ceil() as usize + self.radius + self.frame_len) * self.channels
    }

    pub(crate) fn is_active(&self) -> bool {
        self.mode != Mode::Idle
    }

    /// The source frame the next output frame plays, while active.
    pub(crate) fn position(&self) -> Option<f64> {
        match self.mode {
            Mode::Idle => None,
            Mode::Passthrough(position) => Some(position as f64),
            Mode::Stretching
                if self.output_read < self.output_frames && !self.chunk_before_seek =>
            {
                Some(self.chunk_position + self.output_read as f64 * self.chunk_speed)
            }
            Mode::Stretching => Some(self.nominal),
        }
    }

    /// Jumps to `position`, where the caller has already moved the source.
    /// While stretching, the hop already playing finishes and the window
    /// behind it fades out over the next hop as the first window at the new
    /// position fades in.
    pub(crate) fn seek(&mut self, position: usize) {
        match self.mode {
            Mode::Idle => {}
            Mode::Passthrough(_) => {
                self.clear_input(position);
                self.mode = Mode::Idle;
            }
            Mode::Stretching => {
                self.clear_input(position);
                self.template = None;
                self.prime = false;
                self.nominal = position as f64;
                self.chunk_before_seek = self.output_read < self.output_frames;
            }
        }
    }

    pub(crate) fn render(&mut self, out: &mut [f32], speed: f64, source: &mut impl StretchSource) {
        let channels = self.channels;
        let frames = out.len() / channels;
        let normal = speed == 1.0;
        let mut written = 0;
        while written < frames {
            match self.mode {
                Mode::Idle => {
                    if normal {
                        source.read(&mut out[written * channels..frames * channels]);
                        return;
                    }
                    let position = source.read_frame();
                    self.clear_input(position);
                    self.start(position);
                }
                Mode::Passthrough(position) => {
                    if !normal {
                        self.start(position);
                        continue;
                    }
                    let offset = position.saturating_sub(self.input_start);
                    let available = self.input_frames.saturating_sub(offset);
                    if available == 0 {
                        self.clear_input(source.read_frame());
                        self.mode = Mode::Idle;
                        continue;
                    }
                    let count = available.min(frames - written);
                    let from = (self.head + offset) * channels;
                    out[written * channels..(written + count) * channels]
                        .copy_from_slice(&self.input[from..from + count * channels]);
                    written += count;
                    self.mode = Mode::Passthrough(position + count);
                }
                Mode::Stretching => {
                    if self.output_read == self.output_frames {
                        if normal
                            && self.chunk_speed == 1.0
                            && let Some(position) = self.template
                        {
                            self.accumulator.fill(0.0);
                            self.mode = Mode::Passthrough(position);
                            continue;
                        }
                        self.step(speed, source);
                    }
                    let count = (self.output_frames - self.output_read).min(frames - written);
                    let from = self.output_read * channels;
                    out[written * channels..(written + count) * channels]
                        .copy_from_slice(&self.output[from..from + count * channels]);
                    written += count;
                    self.output_read += count;
                }
            }
        }
    }

    fn start(&mut self, position: usize) {
        self.discard_before(position);
        if self.input_start != position {
            self.clear_input(position);
        }
        self.accumulator.fill(0.0);
        self.output_read = 0;
        self.output_frames = 0;
        self.chunk_before_seek = false;
        self.chunk_speed = 1.0;
        self.template = Some(position);
        self.prime = true;
        self.nominal = position as f64;
        self.mode = Mode::Stretching;
    }

    fn clear_input(&mut self, position: usize) {
        self.head = 0;
        self.input_start = position;
        self.input_frames = 0;
    }

    fn discard_before(&mut self, position: usize) {
        let drop = position
            .saturating_sub(self.input_start)
            .min(self.input_frames);
        self.head += drop;
        self.input_start += drop;
        self.input_frames -= drop;
        if self.input_frames == 0 {
            self.head = 0;
        }
    }

    fn input_end(&self) -> usize {
        self.input_start + self.input_frames
    }

    fn fill_input(&mut self, end: usize, source: &mut impl StretchSource) {
        let channels = self.channels;
        while self.input_end() < end {
            if self.input_frames == self.capacity {
                self.discard_before(self.input_start + self.hop.min(self.input_frames));
            }
            if self.head + self.input_frames == self.capacity {
                self.input.copy_within(
                    self.head * channels..(self.head + self.input_frames) * channels,
                    0,
                );
                self.head = 0;
            }
            let room = self.capacity - self.head - self.input_frames;
            let count = (end - self.input_end()).min(room);
            let from = (self.head + self.input_frames) * channels;
            source.read(&mut self.input[from..from + count * channels]);
            self.input_frames += count;
        }
    }

    fn sample(&self, frame: usize, channel: usize) -> f32 {
        self.input[(self.head + frame - self.input_start) * self.channels + channel]
    }

    fn step(&mut self, speed: f64, source: &mut impl StretchSource) {
        let speed = if speed.is_finite() {
            speed.clamp(MIN_SPEED, MAX_SPEED)
        } else {
            1.0
        };
        let nominal = (self.nominal.max(0.0).floor() as usize).max(self.input_start);
        let end = (nominal + self.radius + self.frame_len).max(
            self.template
                .filter(|template| *template >= self.input_start)
                .map_or(0, |template| template + self.frame_len),
        );
        self.fill_input(end, source);
        let lo = nominal.saturating_sub(self.radius).max(self.input_start);
        let hi = (nominal + self.radius).max(lo);
        self.fill_input(hi + self.frame_len, source);
        let template = self
            .template
            .filter(|template| *template >= self.input_start && template + self.frame_len <= end);
        let start = match template {
            Some(template) => self.best_start(lo, hi, nominal, template),
            None => nominal.clamp(lo, hi),
        };

        let channels = self.channels;
        if std::mem::take(&mut self.prime)
            && let Some(template) = template
        {
            for n in 0..self.hop {
                let weight = self.window[self.hop + n];
                for channel in 0..channels {
                    self.accumulator[n * channels + channel] +=
                        weight * self.sample(template + n, channel);
                }
            }
        }
        let start_offset = (self.head + start - self.input_start) * channels;
        let src = &self.input[start_offset..start_offset + self.frame_len * channels];
        overlap_add(
            &mut self.accumulator[..self.frame_len * channels],
            src,
            &self.window,
            channels,
        );

        let hop_samples = self.hop * channels;
        self.output[..hop_samples].copy_from_slice(&self.accumulator[..hop_samples]);
        self.accumulator.copy_within(hop_samples.., 0);
        let tail = self.accumulator.len() - hop_samples;
        self.accumulator[tail..].fill(0.0);
        self.output_frames = self.hop;
        self.output_read = 0;
        self.chunk_before_seek = false;
        self.chunk_position = self.nominal;
        self.chunk_speed = speed;

        self.template = Some(start + self.hop);
        self.nominal += self.hop as f64 * speed;
        let next = (self.nominal.floor() as usize).saturating_sub(self.radius);
        self.discard_before((start + self.hop).min(next));
    }

    /// The window search runs on one mixed-down signal. Channels in opposite
    /// polarity (a phase-inverted stereo pair) would cancel in a plain sum and
    /// leave nothing to match, so each channel is flipped to agree with the
    /// loudest one before mixing.
    fn align_channel_signs(&mut self, template: usize) {
        let channels = self.channels;
        if channels == 1 {
            return;
        }
        if channels == 2 {
            let base = (self.head + template - self.input_start) * 2;
            let src = &self.input[base..base + self.frame_len * 2];
            let mut e0 = [0.0f64; 4];
            let mut e1 = [0.0f64; 4];
            let mut dot = [0.0f64; 4];
            let mut chunks = src.chunks_exact(8);
            for chunk in &mut chunks {
                for lane in 0..4 {
                    let a = f64::from(chunk[lane * 2]);
                    let b = f64::from(chunk[lane * 2 + 1]);
                    e0[lane] += a * a;
                    e1[lane] += b * b;
                    dot[lane] += a * b;
                }
            }
            for frame in chunks.remainder().chunks_exact(2) {
                let a = f64::from(frame[0]);
                let b = f64::from(frame[1]);
                e0[0] += a * a;
                e1[0] += b * b;
                dot[0] += a * b;
            }
            let energy0 = e0.iter().sum::<f64>();
            let energy1 = e1.iter().sum::<f64>();
            let agreement = dot.iter().sum::<f64>();
            let flip = if agreement < 0.0 { -1.0 } else { 1.0 };
            if energy1 > energy0 {
                self.channel_signs[0] = flip;
                self.channel_signs[1] = 1.0;
            } else {
                self.channel_signs[0] = 1.0;
                self.channel_signs[1] = flip;
            }
            return;
        }
        let mut loudest = 0;
        let mut loudest_energy = -1.0f64;
        for channel in 0..channels {
            let energy: f64 = (0..self.frame_len)
                .map(|i| f64::from(self.sample(template + i, channel)).powi(2))
                .sum();
            if energy > loudest_energy {
                loudest_energy = energy;
                loudest = channel;
            }
        }
        for channel in 0..channels {
            let agreement: f64 = (0..self.frame_len)
                .map(|i| {
                    f64::from(self.sample(template + i, loudest))
                        * f64::from(self.sample(template + i, channel))
                })
                .sum();
            self.channel_signs[channel] = if agreement < 0.0 { -1.0 } else { 1.0 };
        }
    }

    fn best_start(&mut self, lo: usize, hi: usize, nominal: usize, template: usize) -> usize {
        let len = self.frame_len;
        let span = hi - lo;
        let channels = self.channels;
        self.align_channel_signs(template);

        let search_frames = span + len;
        let lo_offset = (self.head + lo - self.input_start) * channels;
        mix_to_mono(
            &self.input[lo_offset..lo_offset + search_frames * channels],
            &self.channel_signs,
            channels,
            &mut self.mono[..search_frames],
        );

        let template_offset = (self.head + template - self.input_start) * channels;
        mix_to_mono(
            &self.input[template_offset..template_offset + len * channels],
            &self.channel_signs,
            channels,
            &mut self.template_mono[..len],
        );

        let template_energy = sum_squares_f64(&self.template_mono[..len]);
        let fallback = nominal.clamp(lo, hi);
        if template_energy < SILENT_ENERGY * len as f64 {
            return fallback;
        }

        let coarse_len = len / COARSE;
        let coarse_count = span / COARSE + 1;
        for (chunk, value) in self.mono[..(coarse_count + coarse_len - 1) * COARSE]
            .chunks_exact(COARSE)
            .zip(self.coarse[..coarse_count + coarse_len - 1].iter_mut())
        {
            *value = chunk[0] + chunk[1] + chunk[2] + chunk[3];
        }
        for (chunk, value) in self.template_mono[..coarse_len * COARSE]
            .chunks_exact(COARSE)
            .zip(self.coarse_template.iter_mut())
        {
            *value = chunk[0] + chunk[1] + chunk[2] + chunk[3];
        }

        let mut energy = sum_squares_f64(&self.coarse[..coarse_len]);
        let mut best_coarse = (fallback - lo) / COARSE;
        let mut best_score = f64::NEG_INFINITY;
        let mut k = 0;
        while k + 4 <= coarse_count {
            let dots = dot4_f64(&self.coarse[k..], &self.coarse_template[..coarse_len]);
            for (step, dot) in dots.into_iter().enumerate() {
                let lag = k + step;
                if lag > 0 {
                    let leaving = f64::from(self.coarse[lag - 1]);
                    let entering = f64::from(self.coarse[lag + coarse_len - 1]);
                    energy = (energy - leaving * leaving + entering * entering).max(0.0);
                }
                let score = dot / energy.max(SILENT_ENERGY).sqrt();
                if score > best_score {
                    best_score = score;
                    best_coarse = lag;
                }
            }
            k += 4;
        }
        while k < coarse_count {
            if k > 0 {
                let leaving = f64::from(self.coarse[k - 1]);
                let entering = f64::from(self.coarse[k + coarse_len - 1]);
                energy = (energy - leaving * leaving + entering * entering).max(0.0);
            }
            let dot = dot1_f64(
                &self.coarse[k..k + coarse_len],
                &self.coarse_template[..coarse_len],
            );
            let score = dot / energy.max(SILENT_ENERGY).sqrt();
            if score > best_score {
                best_score = score;
                best_coarse = k;
            }
            k += 1;
        }

        let center = lo + best_coarse * COARSE;
        let from = center.saturating_sub(COARSE - 1).max(lo);
        let to = (center + COARSE - 1).min(hi);
        let mut best = center.clamp(lo, hi);
        let mut best_score = f64::NEG_INFINITY;
        let fine_count = to - from + 1;
        let base_offset = from - lo;
        let mut fine_energy = sum_squares_f64(&self.mono[base_offset..base_offset + len]);
        let mut f = 0;
        while f + 4 <= fine_count {
            let dots = dot4_f64(&self.mono[base_offset + f..], &self.template_mono[..len]);
            for (step, dot) in dots.into_iter().enumerate() {
                let idx = f + step;
                if idx > 0 {
                    let leaving = f64::from(self.mono[base_offset + idx - 1]);
                    let entering = f64::from(self.mono[base_offset + idx + len - 1]);
                    fine_energy = (fine_energy - leaving * leaving + entering * entering).max(0.0);
                }
                let score = dot / fine_energy.max(SILENT_ENERGY).sqrt();
                if score > best_score {
                    best_score = score;
                    best = from + idx;
                }
            }
            f += 4;
        }
        while f < fine_count {
            if f > 0 {
                let leaving = f64::from(self.mono[base_offset + f - 1]);
                let entering = f64::from(self.mono[base_offset + f + len - 1]);
                fine_energy = (fine_energy - leaving * leaving + entering * entering).max(0.0);
            }
            let dot = dot1_f64(
                &self.mono[base_offset + f..base_offset + f + len],
                &self.template_mono[..len],
            );
            let score = dot / fine_energy.max(SILENT_ENERGY).sqrt();
            if score > best_score {
                best_score = score;
                best = from + f;
            }
            f += 1;
        }
        best
    }
}

fn overlap_add(acc: &mut [f32], src: &[f32], window: &[f32], channels: usize) {
    match channels {
        1 => {
            for ((dst, &sample), &weight) in acc.iter_mut().zip(src).zip(window) {
                *dst += weight * sample;
            }
        }
        2 => {
            for ((dst, frame), &weight) in
                acc.chunks_exact_mut(2).zip(src.chunks_exact(2)).zip(window)
            {
                dst[0] += weight * frame[0];
                dst[1] += weight * frame[1];
            }
        }
        _ => {
            for ((dst, frame), &weight) in acc
                .chunks_exact_mut(channels)
                .zip(src.chunks_exact(channels))
                .zip(window)
            {
                for (out, &sample) in dst.iter_mut().zip(frame) {
                    *out += weight * sample;
                }
            }
        }
    }
}

fn mix_to_mono(src: &[f32], signs: &[f32], channels: usize, dst: &mut [f32]) {
    match channels {
        1 => dst.copy_from_slice(src),
        2 => {
            let s0 = signs[0];
            let s1 = signs[1];
            for (frame, out) in src.chunks_exact(2).zip(dst.iter_mut()) {
                *out = s0 * frame[0] + s1 * frame[1];
            }
        }
        _ => {
            for (frame, out) in src.chunks_exact(channels).zip(dst.iter_mut()) {
                let mut sum = 0.0f32;
                for (&sign, &sample) in signs.iter().zip(frame) {
                    sum += sign * sample;
                }
                *out = sum;
            }
        }
    }
}

fn sum_squares_f64(samples: &[f32]) -> f64 {
    let mut acc = [0.0f64; 4];
    let mut chunks = samples.chunks_exact(4);
    for chunk in &mut chunks {
        for lane in 0..4 {
            let v = f64::from(chunk[lane]);
            acc[lane] += v * v;
        }
    }
    for &sample in chunks.remainder() {
        let v = f64::from(sample);
        acc[0] += v * v;
    }
    acc[0] + acc[1] + acc[2] + acc[3]
}

fn dot1_f64(a: &[f32], b: &[f32]) -> f64 {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
        return unsafe { avx2::dot1_f64(a, b) };
    }
    dot1_f64_portable(a, b)
}

fn dot1_f64_portable(a: &[f32], b: &[f32]) -> f64 {
    let mut acc = [0.0f64; 4];
    let mut a_chunks = a.chunks_exact(4);
    let mut b_chunks = b.chunks_exact(4);
    for (ac, bc) in (&mut a_chunks).zip(&mut b_chunks) {
        for lane in 0..4 {
            acc[lane] += f64::from(ac[lane]) * f64::from(bc[lane]);
        }
    }
    for (&x, &y) in a_chunks.remainder().iter().zip(b_chunks.remainder()) {
        acc[0] += f64::from(x) * f64::from(y);
    }
    acc[0] + acc[1] + acc[2] + acc[3]
}

fn dot4_f64(haystack: &[f32], template: &[f32]) -> [f64; 4] {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
        return unsafe { avx2::dot4_f64(haystack, template) };
    }
    dot4_f64_portable(haystack, template)
}

fn dot4_f64_portable(haystack: &[f32], template: &[f32]) -> [f64; 4] {
    let len = template.len();
    let h0 = &haystack[..len];
    let h1 = &haystack[1..1 + len];
    let h2 = &haystack[2..2 + len];
    let h3 = &haystack[3..3 + len];
    let mut s0 = [0.0f64; 4];
    let mut s1 = [0.0f64; 4];
    let mut s2 = [0.0f64; 4];
    let mut s3 = [0.0f64; 4];
    let mut i = 0;
    while i + 4 <= len {
        for lane in 0..4 {
            let t = f64::from(template[i + lane]);
            s0[lane] += f64::from(h0[i + lane]) * t;
            s1[lane] += f64::from(h1[i + lane]) * t;
            s2[lane] += f64::from(h2[i + lane]) * t;
            s3[lane] += f64::from(h3[i + lane]) * t;
        }
        i += 4;
    }
    while i < len {
        let t = f64::from(template[i]);
        s0[0] += f64::from(h0[i]) * t;
        s1[0] += f64::from(h1[i]) * t;
        s2[0] += f64::from(h2[i]) * t;
        s3[0] += f64::from(h3[i]) * t;
        i += 1;
    }
    [
        s0[0] + s0[1] + s0[2] + s0[3],
        s1[0] + s1[1] + s1[2] + s1[3],
        s2[0] + s2[1] + s2[2] + s2[3],
        s3[0] + s3[1] + s3[2] + s3[3],
    ]
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod avx2 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    #[inline]
    #[target_feature(enable = "avx2", enable = "fma")]
    unsafe fn hsum(v: __m256d) -> f64 {
        let hi = _mm256_extractf128_pd(v, 1);
        let lo = _mm256_castpd256_pd128(v);
        let sum2 = _mm_add_pd(lo, hi);
        let shuf = _mm_unpackhi_pd(sum2, sum2);
        _mm_cvtsd_f64(_mm_add_sd(sum2, shuf))
    }

    #[target_feature(enable = "avx2", enable = "fma")]
    pub(super) unsafe fn dot1_f64(a: &[f32], b: &[f32]) -> f64 {
        let len = a.len().min(b.len());
        let ap = a.as_ptr();
        let bp = b.as_ptr();
        let mut acc0 = _mm256_setzero_pd();
        let mut acc1 = _mm256_setzero_pd();
        let mut i = 0;
        unsafe {
            while i + 8 <= len {
                let a0 = _mm256_cvtps_pd(_mm_loadu_ps(ap.add(i)));
                let b0 = _mm256_cvtps_pd(_mm_loadu_ps(bp.add(i)));
                acc0 = _mm256_fmadd_pd(a0, b0, acc0);
                let a1 = _mm256_cvtps_pd(_mm_loadu_ps(ap.add(i + 4)));
                let b1 = _mm256_cvtps_pd(_mm_loadu_ps(bp.add(i + 4)));
                acc1 = _mm256_fmadd_pd(a1, b1, acc1);
                i += 8;
            }
            while i + 4 <= len {
                let a0 = _mm256_cvtps_pd(_mm_loadu_ps(ap.add(i)));
                let b0 = _mm256_cvtps_pd(_mm_loadu_ps(bp.add(i)));
                acc0 = _mm256_fmadd_pd(a0, b0, acc0);
                i += 4;
            }
            let mut total = hsum(_mm256_add_pd(acc0, acc1));
            while i < len {
                total += f64::from(*ap.add(i)) * f64::from(*bp.add(i));
                i += 1;
            }
            total
        }
    }

    #[target_feature(enable = "avx2", enable = "fma")]
    pub(super) unsafe fn dot4_f64(haystack: &[f32], template: &[f32]) -> [f64; 4] {
        let len = template.len();
        assert!(haystack.len() >= len + 3);
        let hp = haystack.as_ptr();
        let tp = template.as_ptr();
        let mut s0 = _mm256_setzero_pd();
        let mut s1 = _mm256_setzero_pd();
        let mut s2 = _mm256_setzero_pd();
        let mut s3 = _mm256_setzero_pd();
        let mut i = 0;
        unsafe {
            while i + 4 <= len {
                let t = _mm256_cvtps_pd(_mm_loadu_ps(tp.add(i)));
                s0 = _mm256_fmadd_pd(_mm256_cvtps_pd(_mm_loadu_ps(hp.add(i))), t, s0);
                s1 = _mm256_fmadd_pd(_mm256_cvtps_pd(_mm_loadu_ps(hp.add(i + 1))), t, s1);
                s2 = _mm256_fmadd_pd(_mm256_cvtps_pd(_mm_loadu_ps(hp.add(i + 2))), t, s2);
                s3 = _mm256_fmadd_pd(_mm256_cvtps_pd(_mm_loadu_ps(hp.add(i + 3))), t, s3);
                i += 4;
            }
            let mut out = [hsum(s0), hsum(s1), hsum(s2), hsum(s3)];
            while i < len {
                let t = f64::from(*tp.add(i));
                out[0] += f64::from(*hp.add(i)) * t;
                out[1] += f64::from(*hp.add(i + 1)) * t;
                out[2] += f64::from(*hp.add(i + 2)) * t;
                out[3] += f64::from(*hp.add(i + 3)) * t;
                i += 1;
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    struct VecSource {
        samples: Vec<f32>,
        channels: usize,
        position: usize,
    }

    impl VecSource {
        fn new(samples: Vec<f32>, channels: usize) -> Self {
            Self {
                samples,
                channels,
                position: 0,
            }
        }
    }

    impl StretchSource for VecSource {
        fn read_frame(&self) -> usize {
            self.position
        }

        fn read(&mut self, out: &mut [f32]) {
            for (i, sample) in out.iter_mut().enumerate() {
                *sample = self
                    .samples
                    .get(self.position * self.channels + i)
                    .copied()
                    .unwrap_or(0.0);
            }
            self.position += out.len() / self.channels;
        }
    }

    fn sine(frequency: f64, seconds: f64) -> Vec<f32> {
        let frames = (seconds * f64::from(RATE)) as usize;
        (0..frames)
            .map(|n| {
                ((std::f64::consts::TAU * frequency * n as f64 / f64::from(RATE)).sin() * 0.5)
                    as f32
            })
            .collect()
    }

    fn voice(seconds: f64) -> Vec<f32> {
        let frames = (seconds * f64::from(RATE)) as usize;
        let mut phase = 0.0f64;
        (0..frames)
            .map(|n| {
                let t = n as f64 / f64::from(RATE);
                let pitch = 140.0 + 25.0 * (std::f64::consts::TAU * 3.0 * t).sin();
                phase += std::f64::consts::TAU * pitch / f64::from(RATE);
                let mut value = 0.0;
                for harmonic in 1..=8 {
                    value += (phase * f64::from(harmonic)).sin() / f64::from(harmonic);
                }
                (value * 0.2) as f32
            })
            .collect()
    }

    fn render_blocks(
        stretcher: &mut PreviewStretcher,
        source: &mut VecSource,
        speed: f64,
        frames: usize,
        block: usize,
    ) -> Vec<f32> {
        let channels = source.channels;
        let mut out = vec![0.0; frames * channels];
        for chunk in out.chunks_mut(block * channels) {
            stretcher.render(chunk, speed, source);
        }
        out
    }

    fn max_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    fn zero_crossing_frequency(samples: &[f32]) -> f64 {
        let crossings = samples
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count();
        crossings as f64 * f64::from(RATE) / samples.len() as f64
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples
            .iter()
            .map(|v| f64::from(*v) * f64::from(*v))
            .sum::<f64>()
            / samples.len() as f64)
            .sqrt()
    }

    const SPEEDS: [f64; 7] = [0.5, 0.75, 1.25, 1.5, 1.75, 2.0, 3.0];

    #[test]
    fn initial_input_covers_every_read_in_the_first_output_block() {
        for rate in [16_000, 44_100, 48_000] {
            for speed in crate::PreviewSpeed::ALL {
                let speed = speed.as_f64();
                for frames in [160, 512, 960, 2048] {
                    let mut stretcher = PreviewStretcher::new(rate, 2);
                    let samples = stretcher.initial_input_samples(frames * 2, speed);
                    let mut source = VecSource::new(vec![0.5; samples], 2);
                    let output = render_blocks(&mut stretcher, &mut source, speed, frames, 1024);
                    assert!(
                        source.read_frame() * 2 <= samples,
                        "{rate}Hz {speed}x {frames} frames"
                    );
                    assert!(output.iter().all(|v| (*v - 0.5).abs() < 1e-5));
                }
            }
        }
    }

    #[test]
    fn normal_speed_passes_the_source_through_untouched() {
        let input = voice(1.0);
        let mut source = VecSource::new(input.clone(), 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        let out = render_blocks(&mut stretcher, &mut source, 1.0, 24_000, 512);
        assert_eq!(out, input[..24_000]);
        assert!(!stretcher.is_active());
        assert_eq!(source.read_frame(), 24_000);
    }

    #[test]
    fn every_speed_consumes_exactly_speed_times_the_output() {
        for speed in SPEEDS {
            let mut source = VecSource::new(voice(12.0), 1);
            let mut stretcher = PreviewStretcher::new(RATE, 1);
            let frames = 96_000;
            let out = render_blocks(&mut stretcher, &mut source, speed, frames, 480);
            assert_eq!(out.len(), frames);
            let position = stretcher.position().unwrap();
            let expected = frames as f64 * speed;
            assert!(
                (position - expected).abs() < 1e-6,
                "{speed}x reported {position}, expected {expected}"
            );
            let lookahead = source.read_frame() as f64 - position;
            assert!(
                (0.0..=(4 * stretcher.frame_len) as f64).contains(&lookahead),
                "{speed}x read {lookahead} frames ahead"
            );
        }
    }

    #[test]
    fn a_stretched_tone_keeps_its_pitch_and_level() {
        let sine_step = (std::f64::consts::TAU * 440.0 / f64::from(RATE) * 0.5) as f32;
        for speed in SPEEDS {
            let mut source = VecSource::new(sine(440.0, 10.0), 1);
            let mut stretcher = PreviewStretcher::new(RATE, 1);
            let out = render_blocks(&mut stretcher, &mut source, speed, 96_000, 512);
            let steady = &out[4_800..];
            let frequency = zero_crossing_frequency(steady);
            assert!(
                (frequency - 440.0).abs() < 4.0,
                "{speed}x played {frequency} Hz"
            );
            let level = rms(steady);
            assert!(
                (level - 0.5 / 2f64.sqrt()).abs() < 0.03,
                "{speed}x level {level}"
            );
            let largest_step = max_step(steady);
            assert!(
                largest_step < sine_step * 1.25,
                "{speed}x click of {largest_step} against {sine_step}"
            );
        }
    }

    #[test]
    fn a_stretched_voice_has_no_clicks() {
        let input = voice(10.0);
        let input_step = max_step(&input);
        for speed in SPEEDS {
            let mut source = VecSource::new(input.clone(), 1);
            let mut stretcher = PreviewStretcher::new(RATE, 1);
            let out = render_blocks(&mut stretcher, &mut source, speed, 120_000, 441);
            let step = max_step(&out);
            assert!(
                step < input_step * 1.5,
                "{speed}x step {step} against the source's {input_step}"
            );
        }
    }

    #[test]
    fn switching_from_normal_speed_starts_exactly_where_the_source_was() {
        let input = voice(6.0);
        let mut source = VecSource::new(input.clone(), 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        let mut out = render_blocks(&mut stretcher, &mut source, 1.0, 10_000, 500);
        let switch = out.len();
        let hop = stretcher.hop;
        out.extend(render_blocks(&mut stretcher, &mut source, 2.0, 48_000, 500));
        for (played, original) in out[switch..switch + hop]
            .iter()
            .zip(&input[switch..switch + hop])
        {
            assert!((played - original).abs() < 1e-6);
        }
        assert!(max_step(&out) < max_step(&input) * 1.5);
    }

    #[test]
    fn switching_back_to_normal_speed_returns_the_untouched_source() {
        let input = voice(10.0);
        for speed in SPEEDS {
            let mut source = VecSource::new(input.clone(), 1);
            let mut stretcher = PreviewStretcher::new(RATE, 1);
            let mut out = render_blocks(&mut stretcher, &mut source, speed, 30_000, 512);
            let clock = stretcher.position().unwrap();
            let mut exact_from = None;
            let mut previous: Option<f64> = None;
            for i in 0..48_000 {
                let stretching = stretcher.mode == Mode::Stretching;
                let position = stretcher.position().unwrap_or(source.read_frame() as f64);
                let mut frame = [0.0];
                stretcher.render(&mut frame, 1.0, &mut source);
                out.push(frame[0]);
                if stretching {
                    continue;
                }
                let first = *exact_from.get_or_insert(i);
                if first == i {
                    let expected = clock + i as f64;
                    assert!(
                        (position - expected).abs()
                            <= (stretcher.radius as f64)
                                + stretcher.hop as f64 * (speed - 1.0).abs(),
                        "{speed}x handed back at {position}, the clock read {expected}"
                    );
                }
                assert_eq!(position.fract(), 0.0);
                assert_eq!(frame[0], input[position as usize]);
                if let Some(previous) = previous {
                    assert_eq!(position, previous + 1.0);
                }
                previous = Some(position);
            }
            assert!(exact_from.unwrap() <= 2 * stretcher.hop + 1);
            assert!(!stretcher.is_active(), "{speed}x never handed back");
            assert!(max_step(&out) < max_step(&input) * 1.5);
        }
    }

    #[test]
    fn speed_changes_mid_playback_are_seamless_and_keep_time() {
        let input = voice(30.0);
        let input_step = max_step(&input);
        let mut source = VecSource::new(input, 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        let mut out = Vec::new();
        let mut previous_speed = 1.0;
        for (speed, frames) in [
            (1.0, 9_600),
            (1.25, 9_600),
            (2.0, 9_600),
            (3.0, 9_600),
            (0.5, 9_600),
            (1.75, 9_600),
            (1.0, 9_600),
            (1.5, 9_600),
            (0.75, 9_600),
        ] {
            let before = stretcher.position().unwrap_or(source.read_frame() as f64);
            out.extend(render_blocks(
                &mut stretcher,
                &mut source,
                speed,
                frames,
                480,
            ));
            let after = stretcher.position().unwrap_or(source.read_frame() as f64);
            let advanced = after - before;
            let allowed =
                stretcher.hop as f64 * (speed - previous_speed).abs() + stretcher.radius as f64;
            assert!(
                (advanced - frames as f64 * speed).abs() <= allowed,
                "{speed}x advanced {advanced} for {frames} frames"
            );
            previous_speed = speed;
        }
        let step = max_step(&out);
        assert!(step < input_step * 1.5, "step {step} vs {input_step}");
    }

    #[test]
    fn a_seek_crossfades_and_lands_on_the_new_position() {
        let mut source = VecSource::new(sine(330.0, 20.0), 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        let mut out = render_blocks(&mut stretcher, &mut source, 2.0, 20_000, 480);
        source.position = 400_123;
        stretcher.seek(400_123);
        assert_eq!(stretcher.position(), Some(400_123.0));
        out.extend(render_blocks(&mut stretcher, &mut source, 2.0, 20_000, 480));
        let position = stretcher.position().unwrap();
        assert!((position - (400_123.0 + 40_000.0)).abs() <= 2.0 * stretcher.hop as f64);
        let sine_step = (std::f64::consts::TAU * 330.0 / f64::from(RATE) * 0.5) as f32;
        assert!(max_step(&out) < sine_step * 1.25);
    }

    #[test]
    fn a_seek_while_stretching_at_normal_speed_still_hands_back_the_source() {
        let input = voice(10.0);
        let mut source = VecSource::new(input.clone(), 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        render_blocks(&mut stretcher, &mut source, 1.5, 10_000, 480);
        render_blocks(&mut stretcher, &mut source, 1.0, 100, 100);
        source.position = 200_000;
        stretcher.seek(200_000);
        let hop = stretcher.hop;
        let unfinished = stretcher.output_frames - stretcher.output_read;
        let out = render_blocks(&mut stretcher, &mut source, 1.0, 9_600, 480);
        assert!(!stretcher.is_active());
        assert_eq!(
            out[unfinished + hop..],
            input[200_000 + hop..200_000 + 9_600 - unfinished]
        );
    }

    #[test]
    fn a_seek_while_idle_leaves_the_source_alone() {
        let input = voice(4.0);
        let mut source = VecSource::new(input.clone(), 1);
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        render_blocks(&mut stretcher, &mut source, 1.0, 1_000, 100);
        source.position = 50_000;
        stretcher.seek(50_000);
        let out = render_blocks(&mut stretcher, &mut source, 1.0, 1_000, 100);
        assert_eq!(out, input[50_000..51_000]);
    }

    #[test]
    fn silence_stays_silent_and_finite() {
        let mut source = VecSource::new(vec![0.0; 96_000], 2);
        let mut stretcher = PreviewStretcher::new(RATE, 2);
        let out = render_blocks(&mut stretcher, &mut source, 3.0, 20_000, 512);
        assert!(out.iter().all(|v| *v == 0.0));
        let mut source = VecSource::new(Vec::new(), 2);
        let mut stretcher = PreviewStretcher::new(RATE, 2);
        let out = render_blocks(&mut stretcher, &mut source, 0.5, 20_000, 512);
        assert!(out.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn channels_stay_separate_and_aligned() {
        let left = sine(440.0, 8.0);
        let mut interleaved = Vec::with_capacity(left.len() * 6);
        for value in &left {
            interleaved.extend([*value, 0.0, *value, 0.0, 0.0, -*value]);
        }
        let mut source = VecSource::new(interleaved, 6);
        let mut stretcher = PreviewStretcher::new(RATE, 6);
        let out = render_blocks(&mut stretcher, &mut source, 1.5, 48_000, 512);
        for frame in out.chunks(6) {
            assert_eq!(frame[1], 0.0);
            assert_eq!(frame[3], 0.0);
            assert_eq!(frame[4], 0.0);
            assert_eq!(frame[0], frame[2]);
            assert_eq!(frame[0], -frame[5]);
        }
        let first: Vec<f32> = out.iter().step_by(6).copied().collect();
        assert!(rms(&first[4_800..]) > 0.3);
    }

    #[test]
    fn opposite_polarity_stereo_keeps_its_level() {
        let tone = sine(440.0, 8.0);
        let mut interleaved = Vec::with_capacity(tone.len() * 2);
        for value in &tone {
            interleaved.extend([*value, -*value]);
        }
        for speed in [1.5, 2.0, 3.0] {
            let mut source = VecSource::new(interleaved.clone(), 2);
            let mut stretcher = PreviewStretcher::new(RATE, 2);
            let out = render_blocks(&mut stretcher, &mut source, speed, 96_000, 512);
            let left: Vec<f32> = out.iter().step_by(2).copied().collect();
            let expected = 0.5 / 2f64.sqrt();
            let quietest = left[4_800..]
                .chunks(480)
                .map(rms)
                .fold(f64::INFINITY, f64::min);
            assert!(
                quietest > expected * 0.9,
                "{speed}x dipped to {:.0}% of the tone's level",
                quietest / expected * 100.0
            );
        }
    }

    #[test]
    fn block_size_does_not_change_the_audio() {
        for rate in [44_100, 48_000, 96_000] {
            let input = voice(4.0);
            let mut a = PreviewStretcher::new(rate, 1);
            let mut b = PreviewStretcher::new(rate, 1);
            let mut source_a = VecSource::new(input.clone(), 1);
            let mut source_b = VecSource::new(input, 1);
            let one = render_blocks(&mut a, &mut source_a, 1.75, 30_000, 1);
            let many = render_blocks(&mut b, &mut source_b, 1.75, 30_000, 997);
            assert_eq!(one, many);
        }
    }

    #[test]
    fn long_runs_keep_exact_time_at_two_hours() {
        let mut source = VecSource::new(Vec::new(), 1);
        source.position = 2 * 3_600 * RATE as usize;
        let mut stretcher = PreviewStretcher::new(RATE, 1);
        let start = source.position as f64;
        render_blocks(&mut stretcher, &mut source, 3.0, 480_000, 512);
        let position = stretcher.position().unwrap();
        assert!((position - (start + 1_440_000.0)).abs() < 1e-6);
    }

    #[test]
    fn dot_helpers_match_scalar_reference() {
        for len in [1usize, 3, 4, 7, 8, 15, 360, 1440] {
            let haystack: Vec<f32> = (0..len + 3)
                .map(|i| ((i as f32) * 0.37).sin() * 0.8)
                .collect();
            let template: Vec<f32> = (0..len)
                .map(|i| ((i as f32) * 0.53 + 0.4).cos() * 0.7)
                .collect();
            let expected: Vec<f64> = (0..4)
                .map(|lag| {
                    haystack[lag..lag + len]
                        .iter()
                        .zip(&template)
                        .map(|(&a, &b)| f64::from(a) * f64::from(b))
                        .sum()
                })
                .collect();
            let got4 = dot4_f64(&haystack, &template);
            let got4_port = dot4_f64_portable(&haystack, &template);
            for lag in 0..4 {
                assert!(
                    (got4[lag] - expected[lag]).abs() < 1e-11,
                    "dot4 len={len} lag={lag}: {} vs {}",
                    got4[lag],
                    expected[lag]
                );
                assert!(
                    (got4_port[lag] - expected[lag]).abs() < 1e-11,
                    "dot4_portable len={len} lag={lag}"
                );
                let got1 = dot1_f64(&haystack[lag..lag + len], &template);
                assert!(
                    (got1 - expected[lag]).abs() < 1e-11,
                    "dot1 len={len} lag={lag}"
                );
            }
        }
    }

    #[test]
    #[ignore = "benchmark; run with --release --ignored --nocapture"]
    fn benchmark_preview_stretch() {
        use std::time::Instant;

        let mono_in = voice(20.0);
        let mut stereo_in = Vec::with_capacity(mono_in.len() * 2);
        for (i, &s) in mono_in.iter().enumerate() {
            let r = s * 0.85 + (((i as f32) * 0.03).sin() * 0.05);
            stereo_in.push(s);
            stereo_in.push(r);
        }

        for (channels, label, input) in [
            (2usize, "stereo_48k", &stereo_in),
            (1usize, "mono_48k", &mono_in),
        ] {
            for speed in [1.5f64, 2.0] {
                let out_frames = RATE as usize * 5;
                let hops = out_frames / ((f64::from(RATE) * HOP_SECS).round() as usize);
                let mut times_ms = Vec::new();
                for _ in 0..11 {
                    let mut source = VecSource::new(input.clone(), channels);
                    let mut stretcher = PreviewStretcher::new(RATE, channels);
                    let mut out = vec![0.0f32; 512 * channels];
                    let started = Instant::now();
                    let mut done = 0;
                    while done < out_frames {
                        let n = 512.min(out_frames - done);
                        stretcher.render(&mut out[..n * channels], speed, &mut source);
                        std::hint::black_box(out[0]);
                        done += n;
                    }
                    times_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                times_ms.sort_by(f64::total_cmp);
                let med = times_ms[times_ms.len() / 2];
                let min = times_ms[0];
                let us_per_hop = med * 1000.0 / hops as f64;
                println!(
                    "stretch {label} {speed:.2}x (5s audio, {hops} hops): median={med:.3} ms min={min:.3} ms ({us_per_hop:.1} us/hop)"
                );
            }
        }
    }
}
