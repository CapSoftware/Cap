use super::{AudioSampleWindow, AudioStorage, BLOCK_FRAMES, DecodedAudio, WindowStorage};
use crate::{
    AudioData, AudioRendererTrack, AudioSampleSource, StereoMode, VoiceAudio, VoiceSource,
    render_audio,
};
use std::{hint::black_box, sync::Arc, time::Instant};

fn track(channels: u16, frames: usize, seed: usize, blocked: bool) -> DecodedAudio {
    let samples: Vec<_> = (0..frames * usize::from(channels))
        .map(|i| (((i * 97 + seed) % 1009) as f32 - 504.0) / 600.0)
        .collect();
    if !blocked {
        return DecodedAudio::from(Arc::new(AudioData::from_samples(samples, channels)));
    }
    let blocks = samples
        .chunks(BLOCK_FRAMES * usize::from(channels))
        .map(|chunk| Arc::new(chunk.to_vec()))
        .collect();
    DecodedAudio {
        channels,
        frames,
        storage: AudioStorage::Blocks(blocks),
        voice_profile: Arc::default(),
    }
}

fn pair<'a, T: AudioSampleSource>(
    microphone: &'a T,
    system: &'a T,
) -> [AudioRendererTrack<'a, T>; 2] {
    [
        AudioRendererTrack {
            data: microphone,
            gain: 3.0,
            offset: -137,
            stereo_mode: StereoMode::Stereo,
        },
        AudioRendererTrack {
            data: system,
            gain: -6.0,
            offset: 293,
            stereo_mode: StereoMode::Stereo,
        },
    ]
}

#[test]
#[ignore = "release benchmark"]
fn benchmark_two_track_mix() {
    const FRAMES: usize = 60 * 48_000;
    println!("blocked,mic_channels,chunk_frames,iteration,elapsed_ms,checksum");
    for blocked in [false, true] {
        let system = track(2, FRAMES, 71, blocked);
        for channels in [1, 2] {
            let microphone = track(channels, FRAMES, 101, blocked);
            let tracks = pair(&microphone, &system);
            for chunk in [1024, 1600, 4096] {
                let mut output = vec![0.0; chunk * 2];
                for iteration in 0..13 {
                    let mut checksum = 0_u64;
                    let start = Instant::now();
                    for cursor in (0..FRAMES).step_by(chunk) {
                        let frames = chunk.min(FRAMES - cursor);
                        let written = render_audio(
                            black_box(&tracks),
                            cursor,
                            frames,
                            0,
                            black_box(&mut output),
                        );
                        assert_eq!(written, frames);
                        for &value in &output[written * 2 - 2..written * 2] {
                            checksum = checksum.rotate_left(5) ^ u64::from(value.to_bits());
                        }
                    }
                    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                    if iteration >= 2 {
                        println!(
                            "{blocked},{channels},{chunk},{iteration},{elapsed_ms:.4},{checksum}"
                        );
                    }
                }
            }
        }
    }
}

struct Indexed<'a, T>(&'a T);

impl<T: AudioSampleSource> AudioSampleSource for Indexed<'_, T> {
    fn channels(&self) -> u16 {
        self.0.channels()
    }

    fn sample_count(&self) -> usize {
        self.0.sample_count()
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        self.0.sample(index)
    }
}

#[test]
fn enhanced_window_ending_at_a_system_block_boundary_restarts_the_mix_cleanly() {
    let total = BLOCK_FRAMES * 3;
    let AudioStorage::Blocks(mut blocks) = track(2, total, 71, true).storage else {
        unreachable!()
    };
    let window = AudioSampleWindow {
        channels: 2,
        frames: total,
        available: BLOCK_FRAMES..total,
        storage: WindowStorage::Blocks {
            first_block: 1,
            blocks: blocks.split_off(1),
        },
    };
    let system = VoiceSource::Original(&window);
    let cursor = BLOCK_FRAMES * 2 - 293 - 5;
    let enhanced = VoiceAudio {
        samples: vec![0.25; 5],
        channels: 1,
        start: cursor - 137,
        total_samples: total,
    };
    let mic = VoiceSource::Enhanced(&enhanced);
    let mut actual = [13.0; 38];
    let mut expected = actual;
    assert_eq!(
        render_audio(&pair(&mic, &system), cursor, 17, 2, &mut actual),
        17
    );
    assert_eq!(
        render_audio(
            &pair(&Indexed(&mic), &Indexed(&system)),
            cursor,
            17,
            2,
            &mut expected
        ),
        17
    );
    assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
}

#[test]
fn two_track_mix_matches_indexed_reads_at_staggered_block_edges() {
    let total = BLOCK_FRAMES * 3 + 491;
    let system = track(2, total, 71, true);
    for channels in [1, 2] {
        let microphone = track(channels, total - 17, 101, true);
        let tracks = pair(&microphone, &system);
        let indexed_mic = Indexed(&microphone);
        let indexed_system = Indexed(&system);
        let reference = pair(&indexed_mic, &indexed_system);
        for (cursor, count) in [
            (0, 1024),
            (137, 1),
            (BLOCK_FRAMES - 294, 432),
            (BLOCK_FRAMES - 512, 1025),
            (BLOCK_FRAMES + 137, BLOCK_FRAMES * 2 + 1),
            (total - 512, 1024),
            (total + 137, 1),
        ] {
            let mut actual = vec![13.0; 2 * count + 7];
            let mut expected = actual.clone();
            let written = render_audio(&tracks, cursor, count, 3, &mut actual);
            assert_eq!(
                written,
                render_audio(&reference, cursor, count, 3, &mut expected)
            );
            for (i, (a, b)) in actual.into_iter().zip(expected).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "{channels}/{cursor}/{count}/{i}");
            }
        }
    }
}
