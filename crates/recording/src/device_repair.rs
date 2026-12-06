//! Repairs the device track of a recording that was killed mid-take.
//!
//! The device's own H.264 is written as one fragmented MP4, so a kill can
//! cut its last fragment in half. Recovery validates every packet, so the
//! staged copy is cut back to the last complete group of pictures first.
//! Only recordings with a device sidecar are touched.

use std::path::Path;

fn copy_until(input_path: &Path, output_path: &Path, keep: usize) -> Result<(), ffmpeg::Error> {
    let mut input = ffmpeg::format::input(&input_path)?;
    let mut output = ffmpeg::format::output_as(&output_path, "mp4")?;
    let Some(video) = input.streams().best(ffmpeg::media::Type::Video) else {
        return Err(ffmpeg::Error::StreamNotFound);
    };
    let video_index = video.index();
    let time_base = video.time_base();
    {
        let mut stream = output.add_stream(None::<ffmpeg::Codec>)?;
        stream.set_parameters(video.parameters());
        stream.set_time_base(time_base);
        unsafe {
            (*(*stream.as_mut_ptr()).codecpar).codec_tag = 0;
        }
    }
    output.write_header()?;
    let out_time_base = output
        .stream(0)
        .map(|stream| stream.time_base())
        .unwrap_or(time_base);
    let mut written = 0;
    let mut packet = ffmpeg::Packet::empty();
    while written < keep && packet.read(&mut input).is_ok() {
        if packet.stream() != video_index {
            continue;
        }
        packet.set_stream(0);
        packet.rescale_ts(time_base, out_time_base);
        packet.set_position(-1);
        packet.write_interleaved(&mut output)?;
        written += 1;
    }
    output.write_trailer()?;
    Ok(())
}

/// Packets that read cleanly up to the last keyframe before the first read
/// error, or `None` when the whole file reads cleanly.
fn complete_prefix(path: &Path) -> Option<usize> {
    let mut input = ffmpeg::format::input(&path).ok()?;
    let video_index = input.streams().best(ffmpeg::media::Type::Video)?.index();
    let mut packet = ffmpeg::Packet::empty();
    let mut count = 0usize;
    let mut last_keyframe = 0usize;
    loop {
        match packet.read(&mut input) {
            Ok(()) => {
                if packet.stream() != video_index {
                    continue;
                }
                if packet.is_corrupt() {
                    return Some(last_keyframe);
                }
                if packet.is_key() {
                    last_keyframe = count;
                }
                count += 1;
            }
            Err(ffmpeg::Error::Eof) => return None,
            Err(_) => return Some(last_keyframe),
        }
    }
}

pub(crate) fn repair_interrupted_device_tracks(project: &Path) -> std::io::Result<()> {
    if !cap_project::RecordedDevice::path(project).exists() {
        return Ok(());
    }
    let segments = project.join("content/segments");
    let Ok(entries) = std::fs::read_dir(&segments) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let track = entry.path().join("display.mp4");
        if !track.is_file() {
            continue;
        }
        let Some(keep) = complete_prefix(&track) else {
            continue;
        };
        let repaired = entry.path().join("display.repaired.mp4");
        if keep == 0 {
            tracing::warn!(path = %track.display(), "device track has no complete picture group");
            continue;
        }
        match copy_until(&track, &repaired, keep) {
            Ok(()) => {
                std::fs::rename(&repaired, &track)?;
                tracing::info!(path = %track.display(), packets = keep, "cut an interrupted device track back to its last whole picture group");
            }
            Err(error) => {
                let _ = std::fs::remove_file(&repaired);
                tracing::warn!(path = %track.display(), %error, "could not repair an interrupted device track");
            }
        }
    }
    Ok(())
}
