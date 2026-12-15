use std::{collections::HashMap, path::Path, sync::Arc};

use cap_audio::AudioData;
use cap_project::{AudioTrackSegment, ProjectConfiguration};
use tracing::warn;

use crate::{
    SegmentMedia,
    audio::{AudioSegment, AudioSegmentTrack, MUSIC_SILENCE_DB, MusicTracks},
};

fn resolve_music_path(project_path: &Path, path: &str) -> std::path::PathBuf {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project_path.join(candidate)
    }
}

fn music_window(segment: &AudioTrackSegment) -> Option<std::ops::Range<usize>> {
    if !segment.enabled || segment.end <= segment.start || segment.volume_db <= MUSIC_SILENCE_DB {
        return None;
    }
    let rate = AudioData::SAMPLE_RATE as f64;
    let trim = (segment.trim_start.max(0.0) * rate).round() as usize;
    let start = (segment.start * rate).round() as i64;
    let end = (segment.end * rate).round() as i64;
    let duration = end.saturating_sub(start).max(0) as usize;
    (duration > 0).then(|| trim..trim.saturating_add(duration))
}

/// The source sample range (48 kHz frames) of every distinct timeline audio
/// file the mixer will play, keyed by the config path string. Silent, disabled
/// and empty segments are left out because playback never reads them.
pub fn music_track_ranges(project: &ProjectConfiguration) -> HashMap<&str, (usize, usize)> {
    let mut ranges: HashMap<&str, (usize, usize)> = HashMap::new();
    let Some(timeline) = &project.timeline else {
        return ranges;
    };

    for segment in &timeline.audio_segments {
        let Some(window) = music_window(segment) else {
            continue;
        };
        ranges
            .entry(segment.path.as_str())
            .and_modify(|(source_start, source_end)| {
                *source_start = (*source_start).min(window.start);
                *source_end = (*source_end).max(window.end);
            })
            .or_insert((window.start, window.end));
    }
    ranges
}

/// Decodes every distinct music/imported-audio file referenced by the project's
/// timeline audio segments, reusing `cache` so repeated playback/export starts
/// don't re-decode. Returns a snapshot keyed by the config path string for the
/// renderer to mix. Files that fail to decode are skipped (logged) so a missing
/// or corrupt track never aborts playback or export.
pub fn load_music_tracks(
    project: &ProjectConfiguration,
    project_path: &Path,
    cache: &mut MusicTracks,
) -> MusicTracks {
    let mut result = MusicTracks::new();
    let ranges = music_track_ranges(project);

    let mut missing = Vec::new();
    for (path, (source_start, source_end)) in ranges {
        if let Some(data) = cache.get(path)
            && data.covers_source_range(source_start, source_end)
        {
            result.insert(path.to_string(), Arc::clone(data));
        } else {
            missing.push((path, source_start, source_end));
        }
    }

    let decode = |ranges: &[(&str, usize, usize)]| {
        ranges
            .iter()
            .filter_map(|&(path, source_start, source_end)| {
                let resolved = resolve_music_path(project_path, path);
                match AudioData::from_file_range(&resolved, source_start, source_end) {
                    Ok(data) => Some((path.to_string(), Arc::new(data))),
                    Err(error) => {
                        warn!(
                            path = %resolved.display(),
                            error,
                            "Failed to load timeline audio track; skipping"
                        );
                        None
                    }
                }
            })
            .collect::<Vec<_>>()
    };
    let decoded = if missing.len() < 2 {
        decode(&missing)
    } else {
        std::thread::scope(|scope| {
            let (left, right) = missing.split_at(missing.len().div_ceil(2));
            match std::thread::Builder::new().spawn_scoped(scope, || decode(left)) {
                Ok(worker) => {
                    let mut decoded = decode(right);
                    match worker.join() {
                        Ok(other) => decoded.extend(other),
                        Err(panic) => std::panic::resume_unwind(panic),
                    }
                    decoded
                }
                Err(_) => decode(&missing),
            }
        })
    };
    for (path, data) in decoded {
        cache.insert(path.clone(), Arc::clone(&data));
        result.insert(path, data);
    }

    result
}

/// Convenience wrapper for one-shot consumers (e.g. export) that don't keep a
/// persistent decode cache.
pub fn load_music_tracks_uncached(
    project: &ProjectConfiguration,
    project_path: &Path,
) -> MusicTracks {
    let mut cache = MusicTracks::new();
    load_music_tracks(project, project_path, &mut cache)
}

/// Only the export audio worker uses this copy. The editor and waveform
/// cache still address samples by their original offsets in the file.
pub fn prepare_export_music(
    project: &ProjectConfiguration,
    project_path: &Path,
) -> (ProjectConfiguration, MusicTracks) {
    let mut audio = project.clone();
    let tracks = separated_music(&mut audio, project_path)
        .unwrap_or_else(|| load_music_tracks_uncached(project, project_path));
    (audio, tracks)
}

fn separated_music(project: &mut ProjectConfiguration, project_path: &Path) -> Option<MusicTracks> {
    let [a, b] = project.timeline.as_mut()?.audio_segments.as_mut_slice() else {
        return None;
    };
    if a.path != b.path {
        return None;
    }
    let (first, last) = if a.trim_start <= b.trim_start {
        (a, b)
    } else {
        (b, a)
    };
    let early = music_window(first)?;
    let late = music_window(last)?;
    let gap = late.start.checked_sub(early.end)?;
    let span = late.end.checked_sub(early.start)?;
    // Two decoder opens cost more than reading small gaps. Only split
    // spans of ten minutes or more where at least 75% would be discarded.
    if span < 600 * AudioData::SAMPLE_RATE as usize || span - gap > span / 4 {
        return None;
    }

    let offset = early.len();
    let path = resolve_music_path(project_path, &first.path);
    let data = AudioData::from_pcm_wav_windows(&path, [early, late])?;
    first.trim_start = 0.0;
    last.trim_start = offset as f64 / AudioData::SAMPLE_RATE as f64;
    Some(MusicTracks::from([(first.path.clone(), Arc::new(data))]))
}

/// Waits for a segment track's background decode, degrading a failed track to
/// "no audio" (with a warning) so playback never hard-fails on a corrupt file.
/// Export validates loaders strictly before reaching this point.
async fn loaded_track(
    loader: &crate::AudioLoader,
    label: &str,
) -> Option<Arc<cap_audio::DecodedAudio>> {
    match loader.get().await {
        Ok(audio) => audio,
        Err(error) => {
            warn!(%error, "Failed to load {label} track; continuing without it");
            None
        }
    }
}

pub async fn get_audio_segments(segments: &[SegmentMedia]) -> Vec<AudioSegment> {
    let mut out = Vec::with_capacity(segments.len());

    for s in segments {
        let audio = loaded_track(&s.audio, "mic audio").await;
        let system_audio = loaded_track(&s.system_audio, "system audio").await;

        out.push(audio_segment_from_decoded(
            audio,
            system_audio,
            s.audio_timing_repair,
        ));
    }

    out
}

pub fn audio_segment_from_decoded(
    audio: Option<Arc<cap_audio::DecodedAudio>>,
    system_audio: Option<Arc<cap_audio::DecodedAudio>>,
    repair: crate::editor_instance::SegmentAudioTimingRepair,
) -> AudioSegment {
    AudioSegment {
        tracks: [
            audio.map(|a| {
                AudioSegmentTrack::from_decoded(
                    a,
                    |c| c.mic_volume_db,
                    |c| match c.mic_stereo_mode {
                        cap_project::StereoMode::Stereo => cap_audio::StereoMode::Stereo,
                        cap_project::StereoMode::MonoL => cap_audio::StereoMode::MonoL,
                        cap_project::StereoMode::MonoR => cap_audio::StereoMode::MonoR,
                    },
                    |o| o.mic,
                )
                .with_microphone_enhancement()
                .with_timing_offset_secs(repair.mic_offset_secs)
            }),
            system_audio.map(|a| -> AudioSegmentTrack {
                AudioSegmentTrack::from_decoded(
                    a,
                    |c| c.system_volume_db,
                    |_| cap_audio::StereoMode::Stereo,
                    |o| o.system_audio,
                )
                .with_timing_offset_secs(repair.system_audio_offset_secs)
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>(),
    }
}

#[cfg(test)]
mod music_track_range_tests {
    use super::*;

    #[test]
    fn ranges_union_each_files_audible_segments_in_source_frames() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [],
                "zoomSegments": [],
                "audioSegments": [
                    { "start": 0.0, "end": 2.0, "path": "a.mp3", "trimStart": 1.0 },
                    { "start": 10.0, "end": 11.0, "path": "a.mp3", "trimStart": 4.0 },
                    { "start": 0.0, "end": 3.0, "path": "b.mp3" },
                    { "start": 0.0, "end": 3.0, "path": "muted.mp3", "volumeDb": -60.0 },
                    { "start": 0.0, "end": 3.0, "path": "off.mp3", "enabled": false },
                    { "start": 2.0, "end": 2.0, "path": "empty.mp3" }
                ]
            }
        }))
        .expect("the fixture parses");
        let rate = AudioData::SAMPLE_RATE as usize;
        let mut ranges = music_track_ranges(&project).into_iter().collect::<Vec<_>>();
        ranges.sort();
        assert_eq!(
            ranges,
            vec![("a.mp3", (rate, 5 * rate)), ("b.mp3", (0, 3 * rate))]
        );
    }
}

#[cfg(test)]
mod completed_audio_tests {
    use super::*;
    use cap_project::{AudioConfiguration, ClipOffsets};

    #[test]
    fn shared_audio_segment_preserves_arc_gain_stereo_and_timing() {
        let audio = crate::completed_audio::tests::audio();
        let repair = crate::SegmentAudioTimingRepair {
            mic_offset_secs: -0.25,
            system_audio_offset_secs: 0.125,
        };
        let segment = audio_segment_from_decoded(Some(audio.clone()), Some(audio.clone()), repair);
        assert_eq!(segment.tracks.len(), 2);
        for track in &segment.tracks {
            assert!(Arc::ptr_eq(track.data(), &audio));
        }
        let config = AudioConfiguration {
            mic_volume_db: -3.5,
            system_volume_db: -8.0,
            mic_stereo_mode: cap_project::StereoMode::MonoR,
            ..Default::default()
        };
        let offsets = ClipOffsets {
            mic: 0.5,
            system_audio: -0.5,
            ..Default::default()
        };
        assert_eq!(segment.tracks[0].gain(&config), -3.5);
        assert_eq!(segment.tracks[1].gain(&config), -8.0);
        assert!(matches!(
            segment.tracks[0].stereo_mode(&config),
            cap_audio::StereoMode::MonoR
        ));
        assert!(matches!(
            segment.tracks[1].stereo_mode(&config),
            cap_audio::StereoMode::Stereo
        ));
        assert_eq!(segment.tracks[0].offset(&offsets), 0.25);
        assert_eq!(segment.tracks[1].offset(&offsets), -0.375);
        assert!(
            audio_segment_from_decoded(None, None, repair)
                .tracks
                .is_empty()
        );
    }
}
