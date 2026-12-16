use crate::AudioData;

pub const ENERGY_HOP_SECONDS: f64 = 0.005;

const ENERGY_HOP_FRAMES: usize = (ENERGY_HOP_SECONDS * AudioData::SAMPLE_RATE as f64) as usize;

pub struct EnergyEnvelopeTrack<'a> {
    pub slices: &'a [&'a [f32]],
    pub channels: u16,
    pub offset_seconds: f64,
}

#[inline(always)]
fn sum_sq_mono(samples: &[f32]) -> f64 {
    let mut a0 = 0.0f64;
    let mut a1 = 0.0f64;
    let mut a2 = 0.0f64;
    let mut a3 = 0.0f64;
    let (chunks, remainder) = samples.as_chunks::<4>();
    for &[c0, c1, c2, c3] in chunks {
        let s0 = f64::from(c0);
        let s1 = f64::from(c1);
        let s2 = f64::from(c2);
        let s3 = f64::from(c3);
        a0 += s0 * s0;
        a1 += s1 * s1;
        a2 += s2 * s2;
        a3 += s3 * s3;
    }
    let mut total = (a0 + a1) + (a2 + a3);
    for &sample in remainder {
        let s = f64::from(sample);
        total += s * s;
    }
    total
}

#[inline(always)]
fn sum_sq_stereo(samples: &[f32]) -> f64 {
    let mut a0 = 0.0f64;
    let mut a1 = 0.0f64;
    let mut a2 = 0.0f64;
    let mut a3 = 0.0f64;
    let (chunks, remainder) = samples.as_chunks::<8>();
    for &[l0, r0, l1, r1, l2, r2, l3, r3] in chunks {
        let m0 = f64::from(l0) + f64::from(r0);
        let m1 = f64::from(l1) + f64::from(r1);
        let m2 = f64::from(l2) + f64::from(r2);
        let m3 = f64::from(l3) + f64::from(r3);
        a0 += m0 * m0;
        a1 += m1 * m1;
        a2 += m2 * m2;
        a3 += m3 * m3;
    }
    let mut total = (a0 + a1) + (a2 + a3);
    for &[l, r] in remainder.as_chunks::<2>().0 {
        let m = f64::from(l) + f64::from(r);
        total += m * m;
    }
    total * 0.25
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn sum_sq_mono_avx2(samples: &[f32]) -> f64 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_pd();
    let mut acc1 = _mm256_setzero_pd();
    let mut ptr = samples.as_ptr();
    let mut remaining = samples.len();

    while remaining >= 8 {
        let v0 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr) });
        let v1 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr.add(4)) });
        acc0 = _mm256_fmadd_pd(v0, v0, acc0);
        acc1 = _mm256_fmadd_pd(v1, v1, acc1);
        ptr = unsafe { ptr.add(8) };
        remaining -= 8;
    }

    let sum = _mm256_add_pd(acc0, acc1);
    let mut lanes = [0.0f64; 4];
    unsafe { _mm256_storeu_pd(lanes.as_mut_ptr(), sum) };
    let mut total = (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
    for offset in 0..remaining {
        let s = f64::from(unsafe { *ptr.add(offset) });
        total += s * s;
    }
    total
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn sum_sq_stereo_avx2(samples: &[f32]) -> f64 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_pd();
    let mut acc1 = _mm256_setzero_pd();
    let mut ptr = samples.as_ptr();
    let mut remaining = samples.len();

    while remaining >= 16 {
        let a0 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr) });
        let b0 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr.add(4)) });
        let a1 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr.add(8)) });
        let b1 = _mm256_cvtps_pd(unsafe { _mm_loadu_ps(ptr.add(12)) });
        let m0 = _mm256_hadd_pd(a0, b0);
        let m1 = _mm256_hadd_pd(a1, b1);
        acc0 = _mm256_fmadd_pd(m0, m0, acc0);
        acc1 = _mm256_fmadd_pd(m1, m1, acc1);
        ptr = unsafe { ptr.add(16) };
        remaining -= 16;
    }

    let sum = _mm256_add_pd(acc0, acc1);
    let mut lanes = [0.0f64; 4];
    unsafe { _mm256_storeu_pd(lanes.as_mut_ptr(), sum) };
    let mut total = (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
    let mut offset = 0;
    while offset + 2 <= remaining {
        let m = f64::from(unsafe { *ptr.add(offset) }) + f64::from(unsafe { *ptr.add(offset + 1) });
        total += m * m;
        offset += 2;
    }
    total * 0.25
}

#[inline(always)]
fn accumulate_full_hops_mono_scalar(
    dst_sums: &mut [f64],
    dst_counts: &mut [u32],
    full_slice: &[f32],
) {
    for ((dst_sum, dst_count), hop_chunk) in dst_sums
        .iter_mut()
        .zip(dst_counts.iter_mut())
        .zip(full_slice.as_chunks::<ENERGY_HOP_FRAMES>().0)
    {
        *dst_sum += sum_sq_mono(hop_chunk);
        *dst_count += ENERGY_HOP_FRAMES as u32;
    }
}

#[inline(always)]
fn accumulate_full_hops_stereo_scalar(
    dst_sums: &mut [f64],
    dst_counts: &mut [u32],
    full_slice: &[f32],
) {
    for ((dst_sum, dst_count), hop_chunk) in dst_sums
        .iter_mut()
        .zip(dst_counts.iter_mut())
        .zip(full_slice.as_chunks::<{ ENERGY_HOP_FRAMES * 2 }>().0)
    {
        *dst_sum += sum_sq_stereo(hop_chunk);
        *dst_count += ENERGY_HOP_FRAMES as u32;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn accumulate_full_hops_mono_avx2(
    dst_sums: &mut [f64],
    dst_counts: &mut [u32],
    full_slice: &[f32],
) {
    for ((dst_sum, dst_count), hop_chunk) in dst_sums
        .iter_mut()
        .zip(dst_counts.iter_mut())
        .zip(full_slice.as_chunks::<ENERGY_HOP_FRAMES>().0)
    {
        *dst_sum += unsafe { sum_sq_mono_avx2(hop_chunk) };
        *dst_count += ENERGY_HOP_FRAMES as u32;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn accumulate_full_hops_stereo_avx2(
    dst_sums: &mut [f64],
    dst_counts: &mut [u32],
    full_slice: &[f32],
) {
    for ((dst_sum, dst_count), hop_chunk) in dst_sums
        .iter_mut()
        .zip(dst_counts.iter_mut())
        .zip(full_slice.as_chunks::<{ ENERGY_HOP_FRAMES * 2 }>().0)
    {
        *dst_sum += unsafe { sum_sq_stereo_avx2(hop_chunk) };
        *dst_count += ENERGY_HOP_FRAMES as u32;
    }
}

fn accumulate_full_hops_mono(dst_sums: &mut [f64], dst_counts: &mut [u32], full_slice: &[f32]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        unsafe {
            accumulate_full_hops_mono_avx2(dst_sums, dst_counts, full_slice);
        }
        return;
    }
    accumulate_full_hops_mono_scalar(dst_sums, dst_counts, full_slice);
}

fn accumulate_full_hops_stereo(dst_sums: &mut [f64], dst_counts: &mut [u32], full_slice: &[f32]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        unsafe {
            accumulate_full_hops_stereo_avx2(dst_sums, dst_counts, full_slice);
        }
        return;
    }
    accumulate_full_hops_stereo_scalar(dst_sums, dst_counts, full_slice);
}

#[inline]
fn sum_sq_multi(samples: &[f32], channels: usize) -> f64 {
    let inv = 1.0 / channels as f64;
    let mut total = 0.0f64;
    for frame in samples.chunks_exact(channels) {
        let mut mixed = 0.0f64;
        for &sample in frame {
            mixed += f64::from(sample);
        }
        let mono = mixed * inv;
        total += mono * mono;
    }
    total
}

pub fn clip_energy_envelope(tracks: &[EnergyEnvelopeTrack<'_>], duration: f64) -> Vec<f32> {
    let sample_rate = AudioData::SAMPLE_RATE as f64;
    let hop = ENERGY_HOP_FRAMES as i64;
    let hops = ((duration.max(0.0) * sample_rate).ceil() as i64 + hop - 1) / hop;
    let total_hops = hops.max(0) as usize;
    if total_hops == 0 {
        return Vec::new();
    }

    let mut sums = vec![0.0f64; total_hops];
    let mut counts = vec![0u32; total_hops];

    for track in tracks {
        let channels = usize::from(track.channels.max(1));
        let offset = (track.offset_seconds * sample_rate).round() as i64;

        let mut samples_to_skip: u128 = if offset > 0 {
            (offset as u128) * (channels as u128)
        } else {
            0
        };
        let mut hop_index: usize = if offset < 0 {
            let start_frame = (-offset) as u128;
            let idx = start_frame / (ENERGY_HOP_FRAMES as u128);
            if idx >= total_hops as u128 {
                continue;
            }
            idx as usize
        } else {
            0
        };
        let mut in_hop: usize = if offset < 0 {
            ((-offset) as u128 % (ENERGY_HOP_FRAMES as u128)) as usize
        } else {
            0
        };

        let mut pending_channel = 0usize;
        let mut pending_mixed = 0.0f64;

        'slices: for &raw_slice in track.slices {
            let mut slice = raw_slice;
            if samples_to_skip > 0 {
                let len = slice.len() as u128;
                if samples_to_skip >= len {
                    samples_to_skip -= len;
                    continue;
                }
                slice = &slice[samples_to_skip as usize..];
                samples_to_skip = 0;
            }
            if slice.is_empty() {
                continue;
            }

            if pending_channel > 0 {
                let need = (channels - pending_channel).min(slice.len());
                for &sample in &slice[..need] {
                    pending_mixed += f64::from(sample);
                }
                pending_channel += need;
                slice = &slice[need..];
                if pending_channel < channels {
                    continue;
                }
                let mono = pending_mixed / channels as f64;
                pending_channel = 0;
                pending_mixed = 0.0;
                sums[hop_index] += mono * mono;
                counts[hop_index] += 1;
                in_hop += 1;
                if in_hop == ENERGY_HOP_FRAMES {
                    in_hop = 0;
                    hop_index += 1;
                    if hop_index >= total_hops {
                        break 'slices;
                    }
                }
            }

            let mut avail_frames = slice.len() / channels;
            let mut pos = 0usize;

            if in_hop > 0 && avail_frames > 0 {
                let take = (ENERGY_HOP_FRAMES - in_hop).min(avail_frames);
                let chunk = &slice[pos..pos + take * channels];
                sums[hop_index] += match channels {
                    1 => sum_sq_mono(chunk),
                    2 => sum_sq_stereo(chunk),
                    _ => sum_sq_multi(chunk, channels),
                };
                counts[hop_index] += take as u32;
                pos += take * channels;
                avail_frames -= take;
                in_hop += take;
                if in_hop == ENERGY_HOP_FRAMES {
                    in_hop = 0;
                    hop_index += 1;
                    if hop_index >= total_hops {
                        break 'slices;
                    }
                }
            }

            let full_hops = (avail_frames / ENERGY_HOP_FRAMES).min(total_hops - hop_index);
            if full_hops > 0 {
                let hop_samples = ENERGY_HOP_FRAMES * channels;
                let end = pos + full_hops * hop_samples;
                let full_slice = &slice[pos..end];
                let dst_sums = &mut sums[hop_index..hop_index + full_hops];
                let dst_counts = &mut counts[hop_index..hop_index + full_hops];
                match channels {
                    1 => accumulate_full_hops_mono(dst_sums, dst_counts, full_slice),
                    2 => accumulate_full_hops_stereo(dst_sums, dst_counts, full_slice),
                    _ => {
                        for ((dst_sum, dst_count), hop_chunk) in dst_sums
                            .iter_mut()
                            .zip(dst_counts.iter_mut())
                            .zip(full_slice.chunks_exact(hop_samples))
                        {
                            *dst_sum += sum_sq_multi(hop_chunk, channels);
                            *dst_count += ENERGY_HOP_FRAMES as u32;
                        }
                    }
                }
                pos = end;
                avail_frames -= full_hops * ENERGY_HOP_FRAMES;
                hop_index += full_hops;
                if hop_index >= total_hops {
                    break 'slices;
                }
            }

            if avail_frames > 0 {
                let chunk = &slice[pos..pos + avail_frames * channels];
                sums[hop_index] += match channels {
                    1 => sum_sq_mono(chunk),
                    2 => sum_sq_stereo(chunk),
                    _ => sum_sq_multi(chunk, channels),
                };
                counts[hop_index] += avail_frames as u32;
                pos += avail_frames * channels;
                in_hop += avail_frames;
            }

            let remainder = &slice[pos..];
            if !remainder.is_empty() {
                for &sample in remainder {
                    pending_mixed += f64::from(sample);
                }
                pending_channel = remainder.len();
            }
        }
    }

    let per_track = tracks.len().max(1) as f64;
    sums.iter()
        .zip(&counts)
        .map(|(&sum, &count)| {
            if count == 0 {
                0.0
            } else {
                (sum / f64::from(count) * per_track) as f32
            }
        })
        .collect()
}

pub fn smooth_energy_envelope(clip: &[f32]) -> Vec<f32> {
    let len = clip.len();
    if len == 0 {
        return Vec::new();
    }
    if len == 1 {
        return vec![clip[0]];
    }
    let mut smoothed = Vec::with_capacity(len);
    smoothed.push((clip[0] + clip[1]) * 0.5);
    smoothed.extend(clip.windows(3).map(|w| (w[0] + w[1] + w[2]) / 3.0));
    smoothed.push((clip[len - 2] + clip[len - 1]) * 0.5);
    smoothed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_clip_envelope(tracks: &[EnergyEnvelopeTrack<'_>], duration: f64) -> Vec<f32> {
        let sample_rate = AudioData::SAMPLE_RATE as f64;
        let hop = (ENERGY_HOP_SECONDS * sample_rate).round() as i64;
        let hops = ((duration.max(0.0) * sample_rate).ceil() as i64 + hop - 1) / hop;
        let mut sums = vec![0.0f64; hops.max(0) as usize];
        let mut counts = vec![0u32; sums.len()];
        for track in tracks {
            let channels = usize::from(track.channels.max(1));
            let offset = (track.offset_seconds * sample_rate).round() as i64;
            let mut frame: i64 = 0;
            let mut channel = 0usize;
            let mut mixed = 0.0f64;
            'slices: for slice in track.slices {
                for sample in *slice {
                    mixed += f64::from(*sample);
                    channel += 1;
                    if channel < channels {
                        continue;
                    }
                    let source = frame - offset;
                    frame += 1;
                    channel = 0;
                    let mono = mixed / channels as f64;
                    mixed = 0.0;
                    if source < 0 {
                        continue;
                    }
                    let index = (source / hop) as usize;
                    if index >= sums.len() {
                        break 'slices;
                    }
                    sums[index] += mono * mono;
                    counts[index] += 1;
                }
            }
        }
        let per_track = tracks.len().max(1) as f64;
        sums.iter()
            .zip(&counts)
            .map(|(sum, count)| {
                if *count == 0 {
                    0.0
                } else {
                    (sum / f64::from(*count) * per_track) as f32
                }
            })
            .collect()
    }

    fn reference_smooth(clip: &[f32]) -> Vec<f32> {
        (0..clip.len())
            .map(|index| {
                let window = &clip[index.saturating_sub(1)..(index + 2).min(clip.len())];
                window.iter().sum::<f32>() / window.len() as f32
            })
            .collect()
    }

    fn synth_samples(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    fn assert_close(actual: &[f32], expected: &[f32], context: &str) {
        assert_eq!(actual.len(), expected.len(), "{context}");
        for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
            let diff = (a - e).abs();
            let tol = e.abs() * 1e-6 + 1e-12;
            assert!(
                diff <= tol,
                "{context} mismatch at hop {i}: actual={a} expected={e} diff={diff}"
            );
        }
    }

    #[test]
    fn clip_energy_envelope_matches_reference_across_channels_offsets_and_splits() {
        let mono = synth_samples(48_000 * 3 + 137, 0x1234_5678);
        let stereo = synth_samples(48_000 * 3 * 2 + 251, 0x8765_4321);
        let quad = synth_samples(48_000 * 2 * 4 + 19, 0xdead_beef);

        for (name, data, channels) in [
            ("mono", &mono[..], 1u16),
            ("zero-ch", &mono[..], 0u16),
            ("stereo", &stereo[..], 2u16),
            ("quad", &quad[..], 4u16),
        ] {
            for offset in [-0.37, -0.0002, 0.0, 0.0003, 0.25, 5.0, -5.0] {
                for chunk_size in [
                    1usize,
                    3,
                    7,
                    239,
                    240,
                    241,
                    1_001,
                    32_768 * usize::from(channels.max(1)),
                ] {
                    let mut slices: Vec<&[f32]> = data.chunks(chunk_size).collect();
                    if slices.len() > 2 {
                        slices.insert(1, &[]);
                    }
                    let track = [EnergyEnvelopeTrack {
                        slices: &slices,
                        channels,
                        offset_seconds: offset,
                    }];
                    let actual = clip_energy_envelope(&track, 2.5);
                    let expected = reference_clip_envelope(&track, 2.5);
                    assert_close(
                        &actual,
                        &expected,
                        &format!("{name} offset={offset} chunk={chunk_size}"),
                    );
                }
            }
        }

        let mono_slices: Vec<&[f32]> = mono.chunks(32_768).collect();
        let stereo_slices: Vec<&[f32]> = stereo.chunks(65_536).collect();
        let multi = [
            EnergyEnvelopeTrack {
                slices: &mono_slices,
                channels: 1,
                offset_seconds: 0.123,
            },
            EnergyEnvelopeTrack {
                slices: &stereo_slices,
                channels: 2,
                offset_seconds: -0.047,
            },
        ];
        assert_close(
            &clip_energy_envelope(&multi, 3.0),
            &reference_clip_envelope(&multi, 3.0),
            "multi-track",
        );

        assert!(clip_energy_envelope(&multi, 0.0).is_empty());
        assert!(clip_energy_envelope(&multi, -1.0).is_empty());
    }

    #[test]
    fn scalar_and_simd_full_hop_accumulators_match() {
        let mono = synth_samples(ENERGY_HOP_FRAMES * 17, 0x1111_2222);
        let stereo = synth_samples(ENERGY_HOP_FRAMES * 17 * 2, 0x3333_4444);

        let mut mono_scalar_sums = vec![0.0f64; 17];
        let mut mono_scalar_counts = vec![0u32; 17];
        accumulate_full_hops_mono_scalar(&mut mono_scalar_sums, &mut mono_scalar_counts, &mono);

        let mut mono_dispatch_sums = vec![0.0f64; 17];
        let mut mono_dispatch_counts = vec![0u32; 17];
        accumulate_full_hops_mono(&mut mono_dispatch_sums, &mut mono_dispatch_counts, &mono);

        assert_eq!(mono_scalar_counts, mono_dispatch_counts);
        for (a, b) in mono_scalar_sums.iter().zip(&mono_dispatch_sums) {
            assert!((a - b).abs() <= b.abs() * 1e-12 + 1e-15);
        }

        let mut stereo_scalar_sums = vec![0.0f64; 17];
        let mut stereo_scalar_counts = vec![0u32; 17];
        accumulate_full_hops_stereo_scalar(
            &mut stereo_scalar_sums,
            &mut stereo_scalar_counts,
            &stereo,
        );

        let mut stereo_dispatch_sums = vec![0.0f64; 17];
        let mut stereo_dispatch_counts = vec![0u32; 17];
        accumulate_full_hops_stereo(
            &mut stereo_dispatch_sums,
            &mut stereo_dispatch_counts,
            &stereo,
        );

        assert_eq!(stereo_scalar_counts, stereo_dispatch_counts);
        for (a, b) in stereo_scalar_sums.iter().zip(&stereo_dispatch_sums) {
            assert!((a - b).abs() <= b.abs() * 1e-12 + 1e-15);
        }

        struct WrapperTrack<'a> {
            slices: Vec<&'a [f32]>,
            channels: u16,
            offset_seconds: f64,
        }
        fn wrap(tracks: &[WrapperTrack<'_>], duration: f64) -> Vec<f32> {
            let audio_tracks: Vec<EnergyEnvelopeTrack<'_>> = tracks
                .iter()
                .map(|track| EnergyEnvelopeTrack {
                    slices: &track.slices,
                    channels: track.channels,
                    offset_seconds: track.offset_seconds,
                })
                .collect();
            clip_energy_envelope(&audio_tracks, duration)
        }
        let wrapped = wrap(
            &[WrapperTrack {
                slices: vec![&mono],
                channels: 1,
                offset_seconds: 0.0,
            }],
            0.1,
        );
        assert_eq!(wrapped.len(), 20);
    }

    #[test]
    fn smooth_energy_envelope_matches_reference_exactly() {
        for len in [0usize, 1, 2, 3, 4, 17, 1_000] {
            let clip: Vec<f32> = synth_samples(len, 0xabcdef01)
                .into_iter()
                .map(|s| s * s)
                .collect();
            let actual = smooth_energy_envelope(&clip);
            let expected = reference_smooth(&clip);
            assert_eq!(actual.len(), expected.len(), "len={len}");
            for (i, (&a, &e)) in actual.iter().zip(&expected).enumerate() {
                assert_eq!(a.to_bits(), e.to_bits(), "len={len} index={i}");
            }
        }
    }

    #[test]
    #[ignore]
    fn benchmark_clip_energy_envelope() {
        use std::{hint::black_box, time::Instant};

        let duration = 3_600.0;
        let mono = synth_samples(48_000 * 3_600, 0x1234_5678);
        let stereo = synth_samples(48_000 * 3_600 * 2, 0x8765_4321);
        let mono_slices: Vec<&[f32]> = mono.chunks(32_768).collect();
        let stereo_slices: Vec<&[f32]> = stereo.chunks(32_768 * 2).collect();

        let tracks = [
            EnergyEnvelopeTrack {
                slices: &mono_slices,
                channels: 1,
                offset_seconds: 0.0,
            },
            EnergyEnvelopeTrack {
                slices: &stereo_slices,
                channels: 2,
                offset_seconds: 0.015,
            },
        ];

        let expected = reference_clip_envelope(&tracks, duration);
        let actual = clip_energy_envelope(&tracks, duration);
        assert_close(&actual, &expected, "1h bench parity");

        let mut before_runs = Vec::new();
        let mut after_runs = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            black_box(reference_clip_envelope(black_box(&tracks), duration));
            before_runs.push(start.elapsed().as_secs_f64() * 1000.0);

            let start = Instant::now();
            black_box(clip_energy_envelope(black_box(&tracks), duration));
            after_runs.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        before_runs.sort_by(f64::total_cmp);
        after_runs.sort_by(f64::total_cmp);
        let before_med = before_runs[before_runs.len() / 2];
        let after_med = after_runs[after_runs.len() / 2];
        println!(
            "clip_energy_envelope (1h 48kHz mono+stereo, 518.4M samples): before_median={before_med:.2}ms (min={:.2}ms), after_median={after_med:.2}ms (min={:.2}ms), speedup={:.2}x",
            before_runs[0],
            after_runs[0],
            before_med / after_med
        );

        let mut smooth_before = Vec::new();
        let mut smooth_after = Vec::new();
        for _ in 0..15 {
            let start = Instant::now();
            black_box(reference_smooth(black_box(&actual)));
            smooth_before.push(start.elapsed().as_secs_f64() * 1000.0);

            let start = Instant::now();
            black_box(smooth_energy_envelope(black_box(&actual)));
            smooth_after.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        smooth_before.sort_by(f64::total_cmp);
        smooth_after.sort_by(f64::total_cmp);
        let sb_med = smooth_before[smooth_before.len() / 2];
        let sa_med = smooth_after[smooth_after.len() / 2];
        println!(
            "smooth_energy_envelope (1h, 720k hops): before_median={sb_med:.3}ms (min={:.3}ms), after_median={sa_med:.3}ms (min={:.3}ms), speedup={:.2}x",
            smooth_before[0],
            smooth_after[0],
            sb_med / sa_med
        );
    }
}
