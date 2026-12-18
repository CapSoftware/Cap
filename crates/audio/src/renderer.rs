use crate::AudioData;
use std::ops::Range;

pub enum StereoMode {
    Stereo,
    MonoL,
    MonoR,
}

pub trait AudioSampleSource {
    fn channels(&self) -> u16;
    fn sample_count(&self) -> usize;
    fn sample(&self, index: usize) -> Option<&f32>;
    fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
        None
    }
}

impl AudioSampleSource for AudioData {
    fn channels(&self) -> u16 {
        self.channels()
    }

    fn sample_count(&self) -> usize {
        self.samples().len() / self.channels() as usize
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.samples().get(index)
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        self.samples().get(range)
    }
}

pub struct AudioRendererTrack<'a, T: AudioSampleSource = AudioData> {
    pub data: &'a T,
    pub gain: f32,
    pub stereo_mode: StereoMode,
    pub offset: isize,
}

pub fn render_audio<T: AudioSampleSource>(
    tracks: &[AudioRendererTrack<'_, T>],
    offset: usize,
    samples: usize,
    out_offset: usize,
    out: &mut [f32],
) -> usize {
    let samples = samples.min(
        tracks
            .iter()
            .filter_map(|t| {
                let track_samples = t.data.sample_count();
                let available = track_samples as i128 - offset as i128 - t.offset as i128;
                if available > 0 {
                    usize::try_from(available).ok()
                } else {
                    None
                }
            })
            .max()
            .unwrap_or(0),
    );

    if samples == 0 {
        return 0;
    }
    let out = &mut out[out_offset..out_offset + samples * 2];
    match tracks {
        [track] if try_render_single_track(track, offset, out) => return samples,
        [first, second] if try_render_two_tracks(first, second, offset, out) => return samples,
        _ => {}
    }
    out.fill(0.0);

    for track in tracks {
        let gain = gain_for_db(track.gain);
        if gain == f32::NEG_INFINITY {
            continue;
        }
        let source_start = offset as i128 + track.offset as i128;
        let skipped = usize::try_from((-source_start).max(0))
            .unwrap_or(usize::MAX)
            .min(samples);
        let Ok(first) = usize::try_from(source_start.max(0)) else {
            continue;
        };
        let count = (samples - skipped).min(track.data.sample_count().saturating_sub(first));
        if count == 0 {
            continue;
        }
        let output = &mut out[skipped * 2..(skipped + count) * 2];
        match track.data.channels() {
            1 => {
                if let Some(input) = track.data.sample_slice(first..first + count) {
                    mix_mono_slice(input, output, gain);
                } else {
                    for (index, frame) in output.chunks_exact_mut(2).enumerate() {
                        if let Some(sample) = track.data.sample(first + index) {
                            frame[0] += sample * 0.707 * gain;
                            frame[1] += sample * 0.707 * gain;
                        }
                    }
                }
            }
            2 => {
                let input = first
                    .checked_mul(2)
                    .zip((first + count).checked_mul(2))
                    .and_then(|(start, end)| track.data.sample_slice(start..end));
                if let Some(input) = input {
                    mix_stereo_slice(input, output, count, &track.stereo_mode, gain);
                } else {
                    for (index, frame) in output.chunks_exact_mut(2).enumerate() {
                        let base = (first + index).saturating_mul(2);
                        let Some(left) = track.data.sample(base) else {
                            continue;
                        };
                        let Some(right) = base.checked_add(1).and_then(|i| track.data.sample(i))
                        else {
                            continue;
                        };
                        mix_stereo(*left, *right, frame, &track.stereo_mode, gain);
                    }
                }
            }
            _ => {}
        }
    }
    clamp_slice(out);

    samples
}

fn full_track_slice<'a, T: AudioSampleSource>(
    track: &AudioRendererTrack<'a, T>,
    offset: usize,
    frames: usize,
) -> Option<&'a [f32]> {
    let channels = usize::from(track.data.channels());
    let first = usize::try_from(offset as i128 + track.offset as i128).ok()?;
    let start = first.checked_mul(channels)?;
    let len = frames.checked_mul(channels)?;
    let end = start.checked_add(len)?;
    let slice = track.data.sample_slice(start..end)?;
    (slice.len() == len).then_some(slice)
}

fn try_render_single_track<T: AudioSampleSource>(
    track: &AudioRendererTrack<'_, T>,
    offset: usize,
    out: &mut [f32],
) -> bool {
    let gain = gain_for_db(track.gain);
    if gain == f32::NEG_INFINITY {
        out.fill(0.0);
        return true;
    }
    let frames = out.len() / 2;
    match track.data.channels() {
        1 => {
            let Some(input) = full_track_slice(track, offset, frames) else {
                return false;
            };
            render_single_mono_slice(input, out, gain);
            true
        }
        2 if matches!(track.stereo_mode, StereoMode::Stereo) => {
            let Some(input) = full_track_slice(track, offset, frames) else {
                return false;
            };
            render_single_stereo_slice(input, out, gain);
            true
        }
        _ => false,
    }
}

fn try_render_two_tracks<T: AudioSampleSource>(
    first: &AudioRendererTrack<'_, T>,
    second: &AudioRendererTrack<'_, T>,
    offset: usize,
    out: &mut [f32],
) -> bool {
    let g0 = gain_for_db(first.gain);
    let g1 = gain_for_db(second.gain);
    if g0 == f32::NEG_INFINITY && g1 == f32::NEG_INFINITY {
        out.fill(0.0);
        return true;
    }
    if g0 == f32::NEG_INFINITY {
        return try_render_single_track(second, offset, out);
    }
    if g1 == f32::NEG_INFINITY {
        return try_render_single_track(first, offset, out);
    }
    let frames = out.len() / 2;
    match (first.data.channels(), second.data.channels()) {
        (2, 2)
            if matches!(first.stereo_mode, StereoMode::Stereo)
                && matches!(second.stereo_mode, StereoMode::Stereo) =>
        {
            let (Some(a), Some(b)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            render_two_stereo_slices(a, g0, b, g1, out);
            true
        }
        (1, 2) if matches!(second.stereo_mode, StereoMode::Stereo) => {
            let (Some(mono), Some(stereo)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            render_mono_and_stereo_slices(mono, g0, stereo, g1, true, out);
            true
        }
        (2, 1) if matches!(first.stereo_mode, StereoMode::Stereo) => {
            let (Some(stereo), Some(mono)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            render_mono_and_stereo_slices(mono, g1, stereo, g0, false, out);
            true
        }
        (1, 1) => {
            let (Some(a), Some(b)) = (
                full_track_slice(first, offset, frames),
                full_track_slice(second, offset, frames),
            ) else {
                return false;
            };
            render_two_mono_slices(a, g0, b, g1, out);
            true
        }
        _ => false,
    }
}

fn render_single_stereo_slice(input: &[f32], out: &mut [f32], gain: f32) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                render_single_stereo_avx2(input, out, gain);
            }
            return;
        }
        unsafe {
            render_single_stereo_sse2(input, out, gain);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            render_single_stereo_neon(input, out, gain);
        }
        return;
    }
    #[allow(unreachable_code)]
    for (dst, &src) in out.iter_mut().zip(input) {
        *dst = (0.0 + src * gain).clamp(-1.0, 1.0);
    }
}

fn render_single_mono_slice(input: &[f32], out: &mut [f32], gain: f32) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                render_single_mono_avx2(input, out, gain);
            }
            return;
        }
        unsafe {
            render_single_mono_sse2(input, out, gain);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            render_single_mono_neon(input, out, gain);
        }
        return;
    }
    #[allow(unreachable_code)]
    for (&sample, frame) in input.iter().zip(out.chunks_exact_mut(2)) {
        let s = (0.0 + sample * 0.707 * gain).clamp(-1.0, 1.0);
        frame[0] = s;
        frame[1] = s;
    }
}

fn render_two_stereo_slices(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                render_two_stereo_avx2(a, g0, b, g1, out);
            }
            return;
        }
        unsafe {
            render_two_stereo_sse2(a, g0, b, g1, out);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            render_two_stereo_neon(a, g0, b, g1, out);
        }
        return;
    }
    #[allow(unreachable_code)]
    for ((dst, &sa), &sb) in out.iter_mut().zip(a).zip(b) {
        *dst = ((0.0 + sa * g0) + sb * g1).clamp(-1.0, 1.0);
    }
}

fn render_mono_and_stereo_slices(
    mono: &[f32],
    g_mono: f32,
    stereo: &[f32],
    g_stereo: f32,
    mono_first: bool,
    out: &mut [f32],
) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                render_mono_and_stereo_avx2(mono, g_mono, stereo, g_stereo, mono_first, out);
            }
            return;
        }
        unsafe {
            render_mono_and_stereo_sse2(mono, g_mono, stereo, g_stereo, mono_first, out);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            render_mono_and_stereo_neon(mono, g_mono, stereo, g_stereo, mono_first, out);
        }
        return;
    }
    #[allow(unreachable_code)]
    for ((&m, s_frame), o_frame) in mono
        .iter()
        .zip(stereo.chunks_exact(2))
        .zip(out.chunks_exact_mut(2))
    {
        let mv = m * 0.707 * g_mono;
        if mono_first {
            o_frame[0] = ((0.0 + mv) + s_frame[0] * g_stereo).clamp(-1.0, 1.0);
            o_frame[1] = ((0.0 + mv) + s_frame[1] * g_stereo).clamp(-1.0, 1.0);
        } else {
            o_frame[0] = ((0.0 + s_frame[0] * g_stereo) + mv).clamp(-1.0, 1.0);
            o_frame[1] = ((0.0 + s_frame[1] * g_stereo) + mv).clamp(-1.0, 1.0);
        }
    }
}

fn render_two_mono_slices(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                render_two_mono_avx2(a, g0, b, g1, out);
            }
            return;
        }
        unsafe {
            render_two_mono_sse2(a, g0, b, g1, out);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            render_two_mono_neon(a, g0, b, g1, out);
        }
        return;
    }
    #[allow(unreachable_code)]
    for ((&sa, &sb), frame) in a.iter().zip(b).zip(out.chunks_exact_mut(2)) {
        let s = ((0.0 + sa * 0.707 * g0) + sb * 0.707 * g1).clamp(-1.0, 1.0);
        frame[0] = s;
        frame[1] = s;
    }
}

fn mix_mono_slice(input: &[f32], output: &mut [f32], gain: f32) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                mix_mono_avx2(input, output, gain);
            }
            return;
        }
        unsafe {
            mix_mono_sse2(input, output, gain);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            mix_mono_neon(input, output, gain);
        }
        return;
    }
    #[allow(unreachable_code)]
    for (&sample, frame) in input.iter().zip(output.chunks_exact_mut(2)) {
        let scaled = sample * 0.707 * gain;
        frame[0] += scaled;
        frame[1] += scaled;
    }
}

fn clamp_slice(out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                clamp_avx2(out);
            }
            return;
        }
        unsafe {
            clamp_sse2(out);
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            clamp_neon(out);
        }
        return;
    }
    #[allow(unreachable_code)]
    for sample in out {
        *sample = sample.clamp(-1.0, 1.0);
    }
}

#[inline(always)]
fn mix_stereo_slice(
    input: &[f32],
    output: &mut [f32],
    frames: usize,
    mode: &StereoMode,
    gain: f32,
) {
    let frames = frames.min(input.len() / 2).min(output.len() / 2);
    match mode {
        StereoMode::Stereo => {
            let len = frames * 2;
            let input = &input[..len];
            let output = &mut output[..len];
            #[cfg(target_arch = "x86_64")]
            {
                if std::arch::is_x86_feature_detected!("avx2") {
                    unsafe {
                        mix_stereo_avx2(input, output, gain);
                    }
                    return;
                }
                unsafe {
                    mix_stereo_sse2(input, output, gain);
                }
                return;
            }
            #[cfg(target_arch = "aarch64")]
            {
                unsafe {
                    mix_stereo_neon(input, output, gain);
                }
                return;
            }
            #[allow(unreachable_code)]
            for (dst, &src) in output.iter_mut().zip(input) {
                *dst += src * gain;
            }
        }
        StereoMode::MonoL => {
            let mut index = 0;
            while index < frames {
                let base = index * 2;
                let sample = input[base] * gain;
                output[base] += sample;
                output[base + 1] += sample;
                index += 1;
            }
        }
        StereoMode::MonoR => {
            let mut index = 0;
            while index < frames {
                let base = index * 2;
                let sample = input[base + 1] * gain;
                output[base] += sample;
                output[base + 1] += sample;
                index += 1;
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn render_single_stereo_avx2(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let len = input.len().min(out.len());
    let zero = _mm256_setzero_ps();
    let vgain = _mm256_set1_ps(gain);
    let lo = _mm256_set1_ps(-1.0);
    let hi = _mm256_set1_ps(1.0);
    let mut i = 0;
    while i + 8 <= len {
        let v = unsafe { _mm256_loadu_ps(input.as_ptr().add(i)) };
        let acc = _mm256_add_ps(zero, _mm256_mul_ps(v, vgain));
        let clamped = _mm256_min_ps(hi, _mm256_max_ps(lo, acc));
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i), clamped) };
        i += 8;
    }
    while i < len {
        out[i] = (0.0 + input[i] * gain).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn render_single_stereo_sse2(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let len = input.len().min(out.len());
    let zero = _mm_setzero_ps();
    let vgain = _mm_set1_ps(gain);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let v = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let acc = _mm_add_ps(zero, _mm_mul_ps(v, vgain));
        let clamped = _mm_min_ps(hi, _mm_max_ps(lo, acc));
        unsafe { _mm_storeu_ps(out.as_mut_ptr().add(i), clamped) };
        i += 4;
    }
    while i < len {
        out[i] = (0.0 + input[i] * gain).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn render_single_mono_avx2(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let frames = input.len().min(out.len() / 2);
    let zero = _mm_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vgain = _mm_set1_ps(gain);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let acc = _mm_add_ps(zero, _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgain));
        let c = _mm_min_ps(hi, _mm_max_ps(lo, acc));
        let dup_lo = _mm_unpacklo_ps(c, c);
        let dup_hi = _mm_unpackhi_ps(c, c);
        let packed = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(dup_lo), dup_hi);
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i * 2), packed) };
        i += 4;
    }
    while i < frames {
        let s = (0.0 + input[i] * 0.707 * gain).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn render_single_mono_sse2(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let frames = input.len().min(out.len() / 2);
    let zero = _mm_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vgain = _mm_set1_ps(gain);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let acc = _mm_add_ps(zero, _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgain));
        let c = _mm_min_ps(hi, _mm_max_ps(lo, acc));
        let dup_lo = _mm_unpacklo_ps(c, c);
        let dup_hi = _mm_unpackhi_ps(c, c);
        unsafe {
            _mm_storeu_ps(out.as_mut_ptr().add(i * 2), dup_lo);
            _mm_storeu_ps(out.as_mut_ptr().add(i * 2 + 4), dup_hi);
        }
        i += 4;
    }
    while i < frames {
        let s = (0.0 + input[i] * 0.707 * gain).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn render_two_stereo_avx2(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len()).min(out.len());
    let zero = _mm256_setzero_ps();
    let vg0 = _mm256_set1_ps(g0);
    let vg1 = _mm256_set1_ps(g1);
    let lo = _mm256_set1_ps(-1.0);
    let hi = _mm256_set1_ps(1.0);
    let mut i = 0;
    while i + 8 <= len {
        let va = unsafe { _mm256_loadu_ps(a.as_ptr().add(i)) };
        let vb = unsafe { _mm256_loadu_ps(b.as_ptr().add(i)) };
        let acc = _mm256_add_ps(
            _mm256_add_ps(zero, _mm256_mul_ps(va, vg0)),
            _mm256_mul_ps(vb, vg1),
        );
        let clamped = _mm256_min_ps(hi, _mm256_max_ps(lo, acc));
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i), clamped) };
        i += 8;
    }
    while i < len {
        out[i] = ((0.0 + a[i] * g0) + b[i] * g1).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn render_two_stereo_sse2(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len()).min(out.len());
    let zero = _mm_setzero_ps();
    let vg0 = _mm_set1_ps(g0);
    let vg1 = _mm_set1_ps(g1);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let va = unsafe { _mm_loadu_ps(a.as_ptr().add(i)) };
        let vb = unsafe { _mm_loadu_ps(b.as_ptr().add(i)) };
        let acc = _mm_add_ps(_mm_add_ps(zero, _mm_mul_ps(va, vg0)), _mm_mul_ps(vb, vg1));
        let clamped = _mm_min_ps(hi, _mm_max_ps(lo, acc));
        unsafe { _mm_storeu_ps(out.as_mut_ptr().add(i), clamped) };
        i += 4;
    }
    while i < len {
        out[i] = ((0.0 + a[i] * g0) + b[i] * g1).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn render_mono_and_stereo_avx2(
    mono: &[f32],
    g_mono: f32,
    stereo: &[f32],
    g_stereo: f32,
    mono_first: bool,
    out: &mut [f32],
) {
    use std::arch::x86_64::*;
    let frames = mono.len().min(stereo.len() / 2).min(out.len() / 2);
    let zero = _mm256_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vgm = _mm_set1_ps(g_mono);
    let vgs = _mm256_set1_ps(g_stereo);
    let lo = _mm256_set1_ps(-1.0);
    let hi = _mm256_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(mono.as_ptr().add(i)) };
        let mv = _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgm);
        let dup_lo = _mm_unpacklo_ps(mv, mv);
        let dup_hi = _mm_unpackhi_ps(mv, mv);
        let vm = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(dup_lo), dup_hi);
        let vs = _mm256_mul_ps(unsafe { _mm256_loadu_ps(stereo.as_ptr().add(i * 2)) }, vgs);
        let acc = if mono_first {
            _mm256_add_ps(_mm256_add_ps(zero, vm), vs)
        } else {
            _mm256_add_ps(_mm256_add_ps(zero, vs), vm)
        };
        let clamped = _mm256_min_ps(hi, _mm256_max_ps(lo, acc));
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i * 2), clamped) };
        i += 4;
    }
    while i < frames {
        let mv = mono[i] * 0.707 * g_mono;
        let base = i * 2;
        if mono_first {
            out[base] = ((0.0 + mv) + stereo[base] * g_stereo).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + mv) + stereo[base + 1] * g_stereo).clamp(-1.0, 1.0);
        } else {
            out[base] = ((0.0 + stereo[base] * g_stereo) + mv).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + stereo[base + 1] * g_stereo) + mv).clamp(-1.0, 1.0);
        }
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn render_mono_and_stereo_sse2(
    mono: &[f32],
    g_mono: f32,
    stereo: &[f32],
    g_stereo: f32,
    mono_first: bool,
    out: &mut [f32],
) {
    use std::arch::x86_64::*;
    let frames = mono.len().min(stereo.len() / 2).min(out.len() / 2);
    let zero = _mm_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vgm = _mm_set1_ps(g_mono);
    let vgs = _mm_set1_ps(g_stereo);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(mono.as_ptr().add(i)) };
        let mv = _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgm);
        let vm_lo = _mm_unpacklo_ps(mv, mv);
        let vm_hi = _mm_unpackhi_ps(mv, mv);
        let vs_lo = _mm_mul_ps(unsafe { _mm_loadu_ps(stereo.as_ptr().add(i * 2)) }, vgs);
        let vs_hi = _mm_mul_ps(unsafe { _mm_loadu_ps(stereo.as_ptr().add(i * 2 + 4)) }, vgs);
        let (acc_lo, acc_hi) = if mono_first {
            (
                _mm_add_ps(_mm_add_ps(zero, vm_lo), vs_lo),
                _mm_add_ps(_mm_add_ps(zero, vm_hi), vs_hi),
            )
        } else {
            (
                _mm_add_ps(_mm_add_ps(zero, vs_lo), vm_lo),
                _mm_add_ps(_mm_add_ps(zero, vs_hi), vm_hi),
            )
        };
        unsafe {
            _mm_storeu_ps(
                out.as_mut_ptr().add(i * 2),
                _mm_min_ps(hi, _mm_max_ps(lo, acc_lo)),
            );
            _mm_storeu_ps(
                out.as_mut_ptr().add(i * 2 + 4),
                _mm_min_ps(hi, _mm_max_ps(lo, acc_hi)),
            );
        }
        i += 4;
    }
    while i < frames {
        let mv = mono[i] * 0.707 * g_mono;
        let base = i * 2;
        if mono_first {
            out[base] = ((0.0 + mv) + stereo[base] * g_stereo).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + mv) + stereo[base + 1] * g_stereo).clamp(-1.0, 1.0);
        } else {
            out[base] = ((0.0 + stereo[base] * g_stereo) + mv).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + stereo[base + 1] * g_stereo) + mv).clamp(-1.0, 1.0);
        }
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn render_two_mono_avx2(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::x86_64::*;
    let frames = a.len().min(b.len()).min(out.len() / 2);
    let zero = _mm_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vg0 = _mm_set1_ps(g0);
    let vg1 = _mm_set1_ps(g1);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let va = unsafe { _mm_loadu_ps(a.as_ptr().add(i)) };
        let vb = unsafe { _mm_loadu_ps(b.as_ptr().add(i)) };
        let ta = _mm_mul_ps(_mm_mul_ps(va, mono_scale), vg0);
        let tb = _mm_mul_ps(_mm_mul_ps(vb, mono_scale), vg1);
        let c = _mm_min_ps(hi, _mm_max_ps(lo, _mm_add_ps(_mm_add_ps(zero, ta), tb)));
        let dup_lo = _mm_unpacklo_ps(c, c);
        let dup_hi = _mm_unpackhi_ps(c, c);
        let packed = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(dup_lo), dup_hi);
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i * 2), packed) };
        i += 4;
    }
    while i < frames {
        let s = ((0.0 + a[i] * 0.707 * g0) + b[i] * 0.707 * g1).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn render_two_mono_sse2(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::x86_64::*;
    let frames = a.len().min(b.len()).min(out.len() / 2);
    let zero = _mm_setzero_ps();
    let mono_scale = _mm_set1_ps(0.707);
    let vg0 = _mm_set1_ps(g0);
    let vg1 = _mm_set1_ps(g1);
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let va = unsafe { _mm_loadu_ps(a.as_ptr().add(i)) };
        let vb = unsafe { _mm_loadu_ps(b.as_ptr().add(i)) };
        let ta = _mm_mul_ps(_mm_mul_ps(va, mono_scale), vg0);
        let tb = _mm_mul_ps(_mm_mul_ps(vb, mono_scale), vg1);
        let c = _mm_min_ps(hi, _mm_max_ps(lo, _mm_add_ps(_mm_add_ps(zero, ta), tb)));
        unsafe {
            _mm_storeu_ps(out.as_mut_ptr().add(i * 2), _mm_unpacklo_ps(c, c));
            _mm_storeu_ps(out.as_mut_ptr().add(i * 2 + 4), _mm_unpackhi_ps(c, c));
        }
        i += 4;
    }
    while i < frames {
        let s = ((0.0 + a[i] * 0.707 * g0) + b[i] * 0.707 * g1).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn mix_stereo_avx2(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let len = input.len().min(output.len());
    let vgain = _mm256_set1_ps(gain);
    let mut i = 0;
    while i + 8 <= len {
        let src = unsafe { _mm256_loadu_ps(input.as_ptr().add(i)) };
        let dst = unsafe { _mm256_loadu_ps(output.as_ptr().add(i)) };
        let sum = _mm256_add_ps(dst, _mm256_mul_ps(src, vgain));
        unsafe { _mm256_storeu_ps(output.as_mut_ptr().add(i), sum) };
        i += 8;
    }
    while i < len {
        output[i] += input[i] * gain;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn mix_stereo_sse2(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let len = input.len().min(output.len());
    let vgain = _mm_set1_ps(gain);
    let mut i = 0;
    while i + 4 <= len {
        let src = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let dst = unsafe { _mm_loadu_ps(output.as_ptr().add(i)) };
        let sum = _mm_add_ps(dst, _mm_mul_ps(src, vgain));
        unsafe { _mm_storeu_ps(output.as_mut_ptr().add(i), sum) };
        i += 4;
    }
    while i < len {
        output[i] += input[i] * gain;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn mix_mono_avx2(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let frames = input.len().min(output.len() / 2);
    let mono_scale = _mm_set1_ps(0.707);
    let vgain = _mm_set1_ps(gain);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let mv = _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgain);
        let dup_lo = _mm_unpacklo_ps(mv, mv);
        let dup_hi = _mm_unpackhi_ps(mv, mv);
        let vm = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(dup_lo), dup_hi);
        let dst = unsafe { _mm256_loadu_ps(output.as_ptr().add(i * 2)) };
        unsafe { _mm256_storeu_ps(output.as_mut_ptr().add(i * 2), _mm256_add_ps(dst, vm)) };
        i += 4;
    }
    while i < frames {
        let scaled = input[i] * 0.707 * gain;
        output[i * 2] += scaled;
        output[i * 2 + 1] += scaled;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn mix_mono_sse2(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::x86_64::*;
    let frames = input.len().min(output.len() / 2);
    let mono_scale = _mm_set1_ps(0.707);
    let vgain = _mm_set1_ps(gain);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { _mm_loadu_ps(input.as_ptr().add(i)) };
        let mv = _mm_mul_ps(_mm_mul_ps(m, mono_scale), vgain);
        let dup_lo = _mm_unpacklo_ps(mv, mv);
        let dup_hi = _mm_unpackhi_ps(mv, mv);
        unsafe {
            let d0 = _mm_loadu_ps(output.as_ptr().add(i * 2));
            let d1 = _mm_loadu_ps(output.as_ptr().add(i * 2 + 4));
            _mm_storeu_ps(output.as_mut_ptr().add(i * 2), _mm_add_ps(d0, dup_lo));
            _mm_storeu_ps(output.as_mut_ptr().add(i * 2 + 4), _mm_add_ps(d1, dup_hi));
        }
        i += 4;
    }
    while i < frames {
        let scaled = input[i] * 0.707 * gain;
        output[i * 2] += scaled;
        output[i * 2 + 1] += scaled;
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn clamp_avx2(out: &mut [f32]) {
    use std::arch::x86_64::*;
    let len = out.len();
    let lo = _mm256_set1_ps(-1.0);
    let hi = _mm256_set1_ps(1.0);
    let mut i = 0;
    while i + 8 <= len {
        let v = unsafe { _mm256_loadu_ps(out.as_ptr().add(i)) };
        let c = _mm256_min_ps(hi, _mm256_max_ps(lo, v));
        unsafe { _mm256_storeu_ps(out.as_mut_ptr().add(i), c) };
        i += 8;
    }
    while i < len {
        out[i] = out[i].clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn clamp_sse2(out: &mut [f32]) {
    use std::arch::x86_64::*;
    let len = out.len();
    let lo = _mm_set1_ps(-1.0);
    let hi = _mm_set1_ps(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let v = unsafe { _mm_loadu_ps(out.as_ptr().add(i)) };
        let c = _mm_min_ps(hi, _mm_max_ps(lo, v));
        unsafe { _mm_storeu_ps(out.as_mut_ptr().add(i), c) };
        i += 4;
    }
    while i < len {
        out[i] = out[i].clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn render_single_stereo_neon(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::aarch64::*;
    let len = input.len().min(out.len());
    let zero = vdupq_n_f32(0.0);
    let vgain = vdupq_n_f32(gain);
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let v = unsafe { vld1q_f32(input.as_ptr().add(i)) };
        let acc = vaddq_f32(zero, vmulq_f32(v, vgain));
        let clamped = vminq_f32(hi, vmaxq_f32(lo, acc));
        unsafe { vst1q_f32(out.as_mut_ptr().add(i), clamped) };
        i += 4;
    }
    while i < len {
        out[i] = (0.0 + input[i] * gain).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn render_single_mono_neon(input: &[f32], out: &mut [f32], gain: f32) {
    use std::arch::aarch64::*;
    let frames = input.len().min(out.len() / 2);
    let zero = vdupq_n_f32(0.0);
    let mono_scale = vdupq_n_f32(0.707);
    let vgain = vdupq_n_f32(gain);
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { vld1q_f32(input.as_ptr().add(i)) };
        let acc = vaddq_f32(zero, vmulq_f32(vmulq_f32(m, mono_scale), vgain));
        let c = vminq_f32(hi, vmaxq_f32(lo, acc));
        let dup_lo = vzip1q_f32(c, c);
        let dup_hi = vzip2q_f32(c, c);
        unsafe {
            vst1q_f32(out.as_mut_ptr().add(i * 2), dup_lo);
            vst1q_f32(out.as_mut_ptr().add(i * 2 + 4), dup_hi);
        }
        i += 4;
    }
    while i < frames {
        let s = (0.0 + input[i] * 0.707 * gain).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn render_two_stereo_neon(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::aarch64::*;
    let len = a.len().min(b.len()).min(out.len());
    let zero = vdupq_n_f32(0.0);
    let vg0 = vdupq_n_f32(g0);
    let vg1 = vdupq_n_f32(g1);
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let va = unsafe { vld1q_f32(a.as_ptr().add(i)) };
        let vb = unsafe { vld1q_f32(b.as_ptr().add(i)) };
        let acc = vaddq_f32(vaddq_f32(zero, vmulq_f32(va, vg0)), vmulq_f32(vb, vg1));
        let clamped = vminq_f32(hi, vmaxq_f32(lo, acc));
        unsafe { vst1q_f32(out.as_mut_ptr().add(i), clamped) };
        i += 4;
    }
    while i < len {
        out[i] = ((0.0 + a[i] * g0) + b[i] * g1).clamp(-1.0, 1.0);
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn render_mono_and_stereo_neon(
    mono: &[f32],
    g_mono: f32,
    stereo: &[f32],
    g_stereo: f32,
    mono_first: bool,
    out: &mut [f32],
) {
    use std::arch::aarch64::*;
    let frames = mono.len().min(stereo.len() / 2).min(out.len() / 2);
    let zero = vdupq_n_f32(0.0);
    let mono_scale = vdupq_n_f32(0.707);
    let vgm = vdupq_n_f32(g_mono);
    let vgs = vdupq_n_f32(g_stereo);
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { vld1q_f32(mono.as_ptr().add(i)) };
        let mv = vmulq_f32(vmulq_f32(m, mono_scale), vgm);
        let vm_lo = vzip1q_f32(mv, mv);
        let vm_hi = vzip2q_f32(mv, mv);
        let vs_lo = vmulq_f32(unsafe { vld1q_f32(stereo.as_ptr().add(i * 2)) }, vgs);
        let vs_hi = vmulq_f32(unsafe { vld1q_f32(stereo.as_ptr().add(i * 2 + 4)) }, vgs);
        let (acc_lo, acc_hi) = if mono_first {
            (
                vaddq_f32(vaddq_f32(zero, vm_lo), vs_lo),
                vaddq_f32(vaddq_f32(zero, vm_hi), vs_hi),
            )
        } else {
            (
                vaddq_f32(vaddq_f32(zero, vs_lo), vm_lo),
                vaddq_f32(vaddq_f32(zero, vs_hi), vm_hi),
            )
        };
        unsafe {
            vst1q_f32(
                out.as_mut_ptr().add(i * 2),
                vminq_f32(hi, vmaxq_f32(lo, acc_lo)),
            );
            vst1q_f32(
                out.as_mut_ptr().add(i * 2 + 4),
                vminq_f32(hi, vmaxq_f32(lo, acc_hi)),
            );
        }
        i += 4;
    }
    while i < frames {
        let mv = mono[i] * 0.707 * g_mono;
        let base = i * 2;
        if mono_first {
            out[base] = ((0.0 + mv) + stereo[base] * g_stereo).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + mv) + stereo[base + 1] * g_stereo).clamp(-1.0, 1.0);
        } else {
            out[base] = ((0.0 + stereo[base] * g_stereo) + mv).clamp(-1.0, 1.0);
            out[base + 1] = ((0.0 + stereo[base + 1] * g_stereo) + mv).clamp(-1.0, 1.0);
        }
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn render_two_mono_neon(a: &[f32], g0: f32, b: &[f32], g1: f32, out: &mut [f32]) {
    use std::arch::aarch64::*;
    let frames = a.len().min(b.len()).min(out.len() / 2);
    let zero = vdupq_n_f32(0.0);
    let mono_scale = vdupq_n_f32(0.707);
    let vg0 = vdupq_n_f32(g0);
    let vg1 = vdupq_n_f32(g1);
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= frames {
        let va = unsafe { vld1q_f32(a.as_ptr().add(i)) };
        let vb = unsafe { vld1q_f32(b.as_ptr().add(i)) };
        let ta = vmulq_f32(vmulq_f32(va, mono_scale), vg0);
        let tb = vmulq_f32(vmulq_f32(vb, mono_scale), vg1);
        let c = vminq_f32(hi, vmaxq_f32(lo, vaddq_f32(vaddq_f32(zero, ta), tb)));
        unsafe {
            vst1q_f32(out.as_mut_ptr().add(i * 2), vzip1q_f32(c, c));
            vst1q_f32(out.as_mut_ptr().add(i * 2 + 4), vzip2q_f32(c, c));
        }
        i += 4;
    }
    while i < frames {
        let s = ((0.0 + a[i] * 0.707 * g0) + b[i] * 0.707 * g1).clamp(-1.0, 1.0);
        out[i * 2] = s;
        out[i * 2 + 1] = s;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn mix_stereo_neon(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::aarch64::*;
    let len = input.len().min(output.len());
    let vgain = vdupq_n_f32(gain);
    let mut i = 0;
    while i + 4 <= len {
        let src = unsafe { vld1q_f32(input.as_ptr().add(i)) };
        let dst = unsafe { vld1q_f32(output.as_ptr().add(i)) };
        unsafe {
            vst1q_f32(
                output.as_mut_ptr().add(i),
                vaddq_f32(dst, vmulq_f32(src, vgain)),
            )
        };
        i += 4;
    }
    while i < len {
        output[i] += input[i] * gain;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn mix_mono_neon(input: &[f32], output: &mut [f32], gain: f32) {
    use std::arch::aarch64::*;
    let frames = input.len().min(output.len() / 2);
    let mono_scale = vdupq_n_f32(0.707);
    let vgain = vdupq_n_f32(gain);
    let mut i = 0;
    while i + 4 <= frames {
        let m = unsafe { vld1q_f32(input.as_ptr().add(i)) };
        let mv = vmulq_f32(vmulq_f32(m, mono_scale), vgain);
        let dup_lo = vzip1q_f32(mv, mv);
        let dup_hi = vzip2q_f32(mv, mv);
        unsafe {
            let d0 = vld1q_f32(output.as_ptr().add(i * 2));
            let d1 = vld1q_f32(output.as_ptr().add(i * 2 + 4));
            vst1q_f32(output.as_mut_ptr().add(i * 2), vaddq_f32(d0, dup_lo));
            vst1q_f32(output.as_mut_ptr().add(i * 2 + 4), vaddq_f32(d1, dup_hi));
        }
        i += 4;
    }
    while i < frames {
        let scaled = input[i] * 0.707 * gain;
        output[i * 2] += scaled;
        output[i * 2 + 1] += scaled;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn clamp_neon(out: &mut [f32]) {
    use std::arch::aarch64::*;
    let len = out.len();
    let lo = vdupq_n_f32(-1.0);
    let hi = vdupq_n_f32(1.0);
    let mut i = 0;
    while i + 4 <= len {
        let v = unsafe { vld1q_f32(out.as_ptr().add(i)) };
        unsafe { vst1q_f32(out.as_mut_ptr().add(i), vminq_f32(hi, vmaxq_f32(lo, v))) };
        i += 4;
    }
    while i < len {
        out[i] = out[i].clamp(-1.0, 1.0);
        i += 1;
    }
}

fn mix_stereo(left: f32, right: f32, frame: &mut [f32], mode: &StereoMode, gain: f32) {
    let (left, right) = match mode {
        StereoMode::Stereo => (left, right),
        StereoMode::MonoL => (left, left),
        StereoMode::MonoR => (right, right),
    };
    frame[0] += left * gain;
    frame[1] += right * gain;
}

fn gain_for_db(db: f32) -> f32 {
    match db {
        // Fully mute when at minimum
        v if v <= -30.0 => f32::NEG_INFINITY,
        v => db_to_linear(v),
    }
}
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Source<'a> {
        data: &'a AudioData,
        slices: bool,
    }

    #[test]
    fn empty_stereo_window_at_large_cursor_preserves_silence() {
        struct EmptyWindow;

        impl AudioSampleSource for EmptyWindow {
            fn channels(&self) -> u16 {
                2
            }

            fn sample_count(&self) -> usize {
                usize::MAX
            }

            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
        }

        let mut output = [13.0_f32; 2];
        let tracks = [AudioRendererTrack {
            data: &EmptyWindow,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        assert_eq!(
            render_audio(&tracks, usize::MAX / 2 + 1, 1, 0, &mut output),
            1
        );
        assert_eq!(output, [0.0; 2]);
    }

    impl AudioSampleSource for Source<'_> {
        fn channels(&self) -> u16 {
            self.data.channels()
        }

        fn sample_count(&self) -> usize {
            self.data.sample_count()
        }

        fn sample(&self, index: usize) -> Option<&f32> {
            self.data.sample(index)
        }

        fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
            self.slices.then(|| self.data.sample_slice(range)).flatten()
        }
    }

    fn assert_single_track_mixing_matches_indexed_samples(channels: u16) {
        let data = AudioData::from_raw_f32(
            vec![
                0.0,
                -0.0,
                -2.0,
                2.0,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::from_bits(0x7fc0_1234),
                f32::from_bits(1),
                -f32::from_bits(1),
                0.25,
                -0.25,
                1.0,
                -1.0,
                0.5,
            ],
            channels,
        );
        for gain in [
            f32::NEG_INFINITY,
            -31.0,
            -30.0,
            -6.0,
            0.0,
            6.0,
            f32::INFINITY,
            f32::NAN,
        ] {
            for offset in [-3, 0, 2] {
                for cursor in [0, 1, 4, 100] {
                    for count in [0, 1, 3, 16] {
                        for mode in [0, 1, 2] {
                            let render = |slices| {
                                let source = Source {
                                    data: &data,
                                    slices,
                                };
                                let track = AudioRendererTrack {
                                    data: &source,
                                    gain,
                                    offset,
                                    stereo_mode: match mode {
                                        1 => StereoMode::MonoL,
                                        2 => StereoMode::MonoR,
                                        _ => StereoMode::Stereo,
                                    },
                                };
                                let mut output = [13.0_f32; 36];
                                let rendered =
                                    render_audio(&[track], cursor, count, 2, &mut output);
                                (rendered, output)
                            };
                            let (expected_count, expected) = render(false);
                            let (actual_count, actual) = render(true);
                            assert_eq!(actual_count, expected_count);
                            for (actual, expected) in actual.into_iter().zip(expected) {
                                if expected.is_nan() {
                                    assert!(actual.is_nan());
                                } else {
                                    assert_eq!(actual.to_bits(), expected.to_bits());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn single_stereo_mixing_matches_indexed_samples_at_boundaries() {
        assert_single_track_mixing_matches_indexed_samples(2);
    }

    #[test]
    fn single_mono_mixing_matches_indexed_samples_at_boundaries() {
        assert_single_track_mixing_matches_indexed_samples(1);
    }

    #[test]
    fn partial_stereo_slices_keep_the_unavailable_tail_silent() {
        struct PartialSlice;
        impl AudioSampleSource for PartialSlice {
            fn channels(&self) -> u16 {
                2
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                Some(&[0.25, -0.5, 0.75, -2.0])
            }
        }
        let tracks = [AudioRendererTrack {
            data: &PartialSlice,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        let mut output = [13.0_f32; 12];
        assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
        assert_eq!(
            output,
            [
                13.0, 13.0, 0.25, -0.5, 0.75, -1.0, 0.0, 0.0, 0.0, 0.0, 13.0, 13.0
            ]
        );
    }

    #[test]
    fn partial_mono_slices_keep_the_unavailable_tail_silent() {
        struct PartialSlice;
        impl AudioSampleSource for PartialSlice {
            fn channels(&self) -> u16 {
                1
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                None
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                Some(&[0.25, -0.5])
            }
        }
        let tracks = [AudioRendererTrack {
            data: &PartialSlice,
            gain: 0.0,
            offset: 0,
            stereo_mode: StereoMode::Stereo,
        }];
        let mut output = [13.0_f32; 12];
        assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
        assert_eq!(
            output,
            [
                13.0,
                13.0,
                0.25 * 0.707,
                0.25 * 0.707,
                -0.5 * 0.707,
                -0.5 * 0.707,
                0.0,
                0.0,
                0.0,
                0.0,
                13.0,
                13.0
            ]
        );
    }

    fn assert_muted_tracks_do_not_read_samples(channels: u16) {
        struct Muted(u16);
        impl AudioSampleSource for Muted {
            fn channels(&self) -> u16 {
                self.0
            }
            fn sample_count(&self) -> usize {
                4
            }
            fn sample(&self, _index: usize) -> Option<&f32> {
                panic!("muted sample read")
            }
            fn sample_slice(&self, _range: Range<usize>) -> Option<&[f32]> {
                panic!("muted slice read")
            }
        }
        for gain in [f32::NEG_INFINITY, -31.0, -30.0] {
            let tracks = [AudioRendererTrack {
                data: &Muted(channels),
                gain,
                offset: 0,
                stereo_mode: StereoMode::Stereo,
            }];
            let mut output = [13.0_f32; 12];
            assert_eq!(render_audio(&tracks, 0, 4, 2, &mut output), 4);
            assert_eq!(
                output,
                [
                    13.0, 13.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 13.0, 13.0
                ]
            );
        }
    }

    #[test]
    fn muted_stereo_tracks_do_not_read_samples() {
        assert_muted_tracks_do_not_read_samples(2);
    }

    #[test]
    fn muted_mono_tracks_do_not_read_samples() {
        assert_muted_tracks_do_not_read_samples(1);
    }

    #[test]
    fn contiguous_and_indexed_mixing_preserve_sample_bits_and_output_bounds() {
        let data = [
            AudioData::from_raw_f32(vec![0.5, -0.75, 0.25, -0.5], 1),
            AudioData::from_raw_f32(vec![0.25, -0.5, 0.75, 0.125, -0.25, 0.5], 2),
            AudioData::from_raw_f32(vec![0.5, -0.75, -0.25, 0.25, 0.125, -0.5, 0.25, 0.75], 2),
        ];
        let expected = [
            1095761920, 1095761920, 1059061760, 3206545408, 1048576000, 1061158912, 1056243188,
            3189113880, 3197074670, 1046545956, 1043660276, 1043660276, 3199532532, 3199532532,
            1095761920, 1095761920, 1095761920, 1095761920,
        ];
        for slices in [false, true] {
            let sources = data.each_ref().map(|data| Source { data, slices });
            let tracks = [
                AudioRendererTrack {
                    data: &sources[0],
                    gain: 0.0,
                    offset: -2,
                    stereo_mode: StereoMode::Stereo,
                },
                AudioRendererTrack {
                    data: &sources[1],
                    gain: 0.0,
                    offset: 1,
                    stereo_mode: StereoMode::MonoR,
                },
                AudioRendererTrack {
                    data: &sources[2],
                    gain: 0.0,
                    offset: 0,
                    stereo_mode: StereoMode::Stereo,
                },
            ];
            let mut output = [13.0_f32; 18];
            assert_eq!(render_audio(&tracks, 0, 7, 2, &mut output), 6);
            assert_eq!(output.map(f32::to_bits), expected);
        }
    }

    fn track(data: &AudioData, offset: isize) -> AudioRendererTrack<'_> {
        AudioRendererTrack {
            data,
            gain: 0.0,
            stereo_mode: StereoMode::Stereo,
            offset,
        }
    }

    // The mix read index is `offset + i + track.offset`, so the cursor and the
    // per-track offset both move the source read position.
    #[test]
    fn reads_from_cursor_and_track_offset() {
        // Stereo ramp: frame k carries L = R = (k + 1) / 100.
        let mut samples = Vec::new();
        for k in 0..10 {
            let v = (k as f32 + 1.0) / 100.0;
            samples.push(v);
            samples.push(v);
        }
        let data = AudioData::from_raw_f32(samples, 2);

        let mut out = vec![0.0; 4 * 2];
        let rendered = render_audio(&[track(&data, 0)], 3, 4, 0, &mut out);
        assert_eq!(rendered, 4);
        // cursor 3 -> first output frame reads source frame 3 (value 0.04).
        assert!((out[0] - 0.04).abs() < 1e-6);
        assert!((out[2] - 0.05).abs() < 1e-6);

        let mut out = vec![0.0; 4 * 2];
        render_audio(&[track(&data, 2)], 3, 4, 0, &mut out);
        // cursor 3 + track offset 2 -> source frame 5 (value 0.06).
        assert!((out[0] - 0.06).abs() < 1e-6);
    }

    #[test]
    fn negative_offset_delays_track_with_leading_silence() {
        let mut samples = Vec::new();
        for k in 0..4 {
            let v = (k as f32 + 1.0) / 10.0;
            samples.push(v);
            samples.push(v);
        }
        let data = AudioData::from_raw_f32(samples, 2);

        let mut out = vec![0.0; 6 * 2];
        let rendered = render_audio(&[track(&data, -2)], 0, 6, 0, &mut out);

        assert_eq!(rendered, 6);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[2], 0.0);
        assert!((out[4] - 0.1).abs() < 1e-6);
        assert!((out[10] - 0.4).abs() < 1e-6);
    }

    // Regression guard for commit 2a6dce7: render mixes up to the LONGEST track
    // and pads shorter tracks with silence (the `.max()` in render_audio). A
    // `.min()` here would truncate the mix to the shortest track.
    #[test]
    fn mixes_to_longest_track_padding_short_with_silence() {
        let long = AudioData::from_raw_f32(vec![0.5; 20], 2); // 10 stereo frames
        let short = AudioData::from_raw_f32(vec![0.25; 8], 2); // 4 stereo frames

        let mut out = vec![0.0; 10 * 2];
        let rendered = render_audio(&[track(&long, 0), track(&short, 0)], 0, 10, 0, &mut out);

        assert_eq!(
            rendered, 10,
            "must render up to the longest track, not the shortest"
        );
        // Frames 0..4 mix both tracks.
        assert!((out[0] - 0.75).abs() < 1e-6);
        assert!((out[3 * 2] - 0.75).abs() < 1e-6);
        // Frames 4..10: short track exhausted -> contributes silence, long track remains.
        assert!((out[4 * 2] - 0.5).abs() < 1e-6);
        assert!((out[9 * 2] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn two_track_fused_mixing_matches_indexed_samples_bit_for_bit() {
        let edge_values = [
            0.0,
            -0.0,
            -2.0,
            2.0,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::from_bits(0x7fc0_1234),
            f32::from_bits(1),
            -f32::from_bits(1),
            0.25,
            -0.25,
            1.0,
            -1.0,
            0.5,
            -0.75,
            0.625,
            0.125,
            -0.875,
            0.33,
            -0.44,
        ];
        let mono_a = AudioData::from_raw_f32(edge_values.to_vec(), 1);
        let mono_b = AudioData::from_raw_f32(edge_values.iter().rev().copied().collect(), 1);
        let stereo_a = AudioData::from_raw_f32(
            edge_values
                .iter()
                .chain(edge_values.iter().rev())
                .copied()
                .collect(),
            2,
        );
        let stereo_b = AudioData::from_raw_f32(
            edge_values
                .iter()
                .rev()
                .chain(edge_values.iter())
                .copied()
                .collect(),
            2,
        );

        let pairs: [(&AudioData, &AudioData); 4] = [
            (&stereo_a, &stereo_b),
            (&mono_a, &stereo_b),
            (&stereo_a, &mono_b),
            (&mono_a, &mono_b),
        ];
        let gains = [
            f32::NEG_INFINITY,
            -31.0,
            -30.0,
            -6.0,
            0.0,
            6.0,
            f32::INFINITY,
            f32::NAN,
        ];

        for (a, b) in pairs {
            for &g0 in &gains {
                for &g1 in &gains {
                    for &count in &[0usize, 1, 3, 4, 5, 8, 9, 13, 17] {
                        let render = |slices| {
                            let s0 = Source { data: a, slices };
                            let s1 = Source { data: b, slices };
                            let tracks = [
                                AudioRendererTrack {
                                    data: &s0,
                                    gain: g0,
                                    offset: 0,
                                    stereo_mode: StereoMode::Stereo,
                                },
                                AudioRendererTrack {
                                    data: &s1,
                                    gain: g1,
                                    offset: 0,
                                    stereo_mode: StereoMode::Stereo,
                                },
                            ];
                            let mut output = [13.0_f32; 40];
                            let rendered = render_audio(&tracks, 1, count, 2, &mut output);
                            (rendered, output)
                        };
                        let (expected_count, expected) = render(false);
                        let (actual_count, actual) = render(true);
                        assert_eq!(actual_count, expected_count);
                        for (actual, expected) in actual.into_iter().zip(expected) {
                            if expected.is_nan() {
                                assert!(actual.is_nan());
                            } else {
                                assert_eq!(actual.to_bits(), expected.to_bits());
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn sse2_paths_match_scalar_bit_for_bit() {
        let a: Vec<f32> = (0..26).map(|i| (i as f32 - 12.0) * 0.17).collect();
        let b: Vec<f32> = (0..26).map(|i| (13.0 - i as f32) * 0.13).collect();
        let m0: Vec<f32> = (0..13).map(|i| (i as f32 - 6.0) * 0.21).collect();
        let m1: Vec<f32> = (0..13).map(|i| (5.0 - i as f32) * 0.19).collect();
        let g0 = db_to_linear(-2.0);
        let g1 = db_to_linear(1.5);

        let mut sse_out = [0.0; 26];
        let mut scalar_out = [0.0; 26];
        unsafe { render_single_stereo_sse2(&a, &mut sse_out, g0) };
        for (dst, &src) in scalar_out.iter_mut().zip(&a) {
            *dst = (0.0 + src * g0).clamp(-1.0, 1.0);
        }
        assert_eq!(
            sse_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            scalar_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );

        unsafe { render_single_mono_sse2(&m0, &mut sse_out, g0) };
        for (&s, frame) in m0.iter().zip(scalar_out.chunks_exact_mut(2)) {
            let v = (0.0 + s * 0.707 * g0).clamp(-1.0, 1.0);
            frame[0] = v;
            frame[1] = v;
        }
        assert_eq!(
            sse_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            scalar_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );

        unsafe { render_two_stereo_sse2(&a, g0, &b, g1, &mut sse_out) };
        for ((dst, &sa), &sb) in scalar_out.iter_mut().zip(&a).zip(&b) {
            *dst = ((0.0 + sa * g0) + sb * g1).clamp(-1.0, 1.0);
        }
        assert_eq!(
            sse_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            scalar_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );

        for mono_first in [true, false] {
            unsafe { render_mono_and_stereo_sse2(&m0, g0, &b, g1, mono_first, &mut sse_out) };
            for ((&m, s), o) in m0
                .iter()
                .zip(b.chunks_exact(2))
                .zip(scalar_out.chunks_exact_mut(2))
            {
                let mv = m * 0.707 * g0;
                if mono_first {
                    o[0] = ((0.0 + mv) + s[0] * g1).clamp(-1.0, 1.0);
                    o[1] = ((0.0 + mv) + s[1] * g1).clamp(-1.0, 1.0);
                } else {
                    o[0] = ((0.0 + s[0] * g1) + mv).clamp(-1.0, 1.0);
                    o[1] = ((0.0 + s[1] * g1) + mv).clamp(-1.0, 1.0);
                }
            }
            assert_eq!(
                sse_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                scalar_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
            );
        }

        unsafe { render_two_mono_sse2(&m0, g0, &m1, g1, &mut sse_out) };
        for ((&s0, &s1), o) in m0.iter().zip(&m1).zip(scalar_out.chunks_exact_mut(2)) {
            let v = ((0.0 + s0 * 0.707 * g0) + s1 * 0.707 * g1).clamp(-1.0, 1.0);
            o[0] = v;
            o[1] = v;
        }
        assert_eq!(
            sse_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            scalar_out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );

        let mut sse_mix = a.clone();
        let mut scalar_mix = a.clone();
        unsafe { mix_stereo_sse2(&b, &mut sse_mix, g1) };
        unsafe { mix_mono_sse2(&m0, &mut sse_mix, g0) };
        unsafe { clamp_sse2(&mut sse_mix) };
        for (dst, &src) in scalar_mix.iter_mut().zip(&b) {
            *dst += src * g1;
        }
        for (&m, frame) in m0.iter().zip(scalar_mix.chunks_exact_mut(2)) {
            let mv = m * 0.707 * g0;
            frame[0] += mv;
            frame[1] += mv;
        }
        for v in &mut scalar_mix {
            *v = v.clamp(-1.0, 1.0);
        }
        assert_eq!(
            sse_mix.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            scalar_mix.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
    }
}
