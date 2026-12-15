use cap_editor::{AudioRenderer, ExportAudioError, ExportAudioPreparation};
use cap_enc_ffmpeg::aac::AACEncoder;
use cap_project::{ProjectConfiguration, RecordingMeta};
use ffmpeg::{ChannelLayout, format, frame::Audio as FFAudio};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

#[test]
#[ignore]
fn write_aac_fixture() {
    ffmpeg::init().unwrap();
    let directory = PathBuf::from(std::env::var_os("CAP_AUDIO_BENCH_DIR").unwrap());
    let output_path = PathBuf::from(std::env::var_os("CAP_AUDIO_BENCH_OUT").unwrap());
    let recording = RecordingMeta::load_for_project(&directory).unwrap();
    let meta = recording.studio_meta().unwrap().clone();
    let project = ProjectConfiguration::load(&directory).unwrap();
    let duration = project
        .timeline
        .as_ref()
        .unwrap()
        .segments
        .iter()
        .map(|segment| segment.end)
        .fold(0.0, f64::max);
    let fps = 30u32;
    let frame_count = (duration * f64::from(fps)).round() as u32;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let segments = runtime
        .block_on(cap_editor::create_segments_without_audio(
            &recording, &meta, false,
        ))
        .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let prepared = ExportAudioPreparation::open(
        &recording,
        &meta,
        cancel.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let mut audio = prepared.finish(&segments).unwrap();
    let mut output = format::output_as(&output_path, "mp4").unwrap();
    let mut encoder = AACEncoder::init_for_export(AudioRenderer::info(), &mut output).unwrap();
    output.write_header().unwrap();
    let mut cursor = 0u64;
    let sample_rate = u64::from(AudioRenderer::SAMPLE_RATE);
    let fps64 = u64::from(fps);
    let mut pcm_hash = 0xcbf2_9ce4_8422_2325u64;
    let mut chunk_hash = 0xcbf2_9ce4_8422_2325u64;
    let mut meta_hash = 0xcbf2_9ce4_8422_2325u64;
    let mut chunks = 0u64;
    for frame in 0..frame_count {
        let end = ((u64::from(frame) + 1) * sample_rate) / fps64;
        if end <= cursor {
            continue;
        }
        let samples = (end - cursor) as usize;
        let pts = cursor as i64;
        cursor = end;
        audio
            .render_chunks(samples, &project, |offset, data| {
                chunks += 1;
                chunk_hash ^= data.len() as u64;
                chunk_hash = chunk_hash.wrapping_mul(0x0000_0100_0000_01b3);
                for value in [offset as u64, pts as u64, samples as u64] {
                    meta_hash ^= value;
                    meta_hash = meta_hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                for sample in data {
                    pcm_hash ^= u64::from(sample.to_bits());
                    pcm_hash = pcm_hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                let mut frame = FFAudio::new(
                    AudioRenderer::SAMPLE_FORMAT,
                    data.len() / 2,
                    ChannelLayout::STEREO,
                );
                frame.set_rate(AudioRenderer::SAMPLE_RATE);
                let bytes = unsafe {
                    std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 4)
                };
                frame.data_mut(0)[..bytes.len()].copy_from_slice(bytes);
                frame.set_pts(Some(pts + offset as i64));
                encoder
                    .send_frame(frame, Duration::MAX, &mut output)
                    .map_err(|error| ExportAudioError::Sink(error.to_string()))
            })
            .unwrap();
    }
    audio.validate_to_end().unwrap();
    encoder.flush(&mut output).unwrap();
    output.write_trailer().unwrap();
    eprintln!(
        "WROTE_AAC {} pcm_hash={pcm_hash:016x} chunks={chunks} chunk_hash={chunk_hash:016x} meta_hash={meta_hash:016x}",
        output_path.display()
    );
}
