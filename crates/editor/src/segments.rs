use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use cap_audio::{
    AudioData, AudioFileDecoder, VOICE_PREROLL_SAMPLES, VOICE_PROFILE_SAMPLES,
    VOICE_TONE_LOOKAHEAD_SAMPLES, VOICE_TONE_LOOKBEHIND_SAMPLES,
};
use cap_project::ProjectConfiguration;
use tracing::warn;

use crate::{
    SegmentMedia,
    audio::{
        AudioSegment, AudioSegmentTrack, MUSIC_SILENCE_DB, MusicTrack, MusicTracks,
        music_window_at, segment_voice_tone,
    },
    editor_instance::SegmentAudioTimingRepair,
};

fn resolve_music_path(project_path: &Path, path: &str) -> std::path::PathBuf {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project_path.join(candidate)
    }
}

/// The merged source sample ranges (48 kHz frames) of every distinct timeline audio
/// file the mixer will play, keyed by the config path string. Silent, disabled
/// and empty segments are left out because playback never reads them.
pub fn music_track_ranges(project: &ProjectConfiguration) -> HashMap<&str, Vec<(usize, usize)>> {
    let mut ranges: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    let Some(timeline) = &project.timeline else {
        return ranges;
    };
    let sample_rate = AudioData::SAMPLE_RATE as f64;

    for segment in &timeline.audio_segments {
        if !segment.enabled || segment.end <= segment.start || segment.volume_db <= MUSIC_SILENCE_DB
        {
            continue;
        }

        let trim_start = (segment.trim_start.max(0.0) * sample_rate).round() as usize;
        let start = (segment.start * sample_rate).round() as i64;
        let end = (segment.end * sample_rate).round() as i64;
        let duration = end.saturating_sub(start).max(0) as usize;
        if duration == 0 {
            continue;
        }

        let trim_end = trim_start.saturating_add(duration);
        ranges
            .entry(segment.path.as_str())
            .or_default()
            .push((trim_start, trim_end));
    }

    const SEEK_PREROLL: usize = 2 * AudioData::SAMPLE_RATE as usize;
    for windows in ranges.values_mut() {
        windows.sort_unstable();
        windows.dedup_by(|next, current| {
            if next.0 > current.1.saturating_add(SEEK_PREROLL) {
                return false;
            }
            current.1 = current.1.max(next.1);
            true
        });
    }
    ranges
}

fn decode_music_windows(
    path: &Path,
    windows: &[(usize, usize)],
    cached: Option<&MusicTrack>,
) -> Result<MusicTrack, String> {
    let mut decoder = AudioFileDecoder::open(path)?;
    windows
        .iter()
        .map(|&(start, end)| {
            if let Some(data) = cached.and_then(|track| music_window_at(track, start))
                && data.source_start_sample() == start
                && data.covered_source_end_sample() == end
            {
                return Ok(Arc::clone(data));
            }
            decoder.decode_range(start..end).map(Arc::new)
        })
        .collect()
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
    for (path, windows) in ranges {
        if let Some(track) = cache.get(path)
            && windows.iter().all(|&(start, end)| {
                music_window_at(track, start)
                    .is_some_and(|data| data.covers_source_range(start, end))
            })
        {
            result.insert(path.to_string(), Arc::clone(track));
        } else {
            missing.push((path, windows));
        }
    }

    let decode = |ranges: &[(&str, Vec<(usize, usize)>)]| {
        ranges
            .iter()
            .filter_map(|(path, windows)| {
                let resolved = resolve_music_path(project_path, path);
                match decode_music_windows(&resolved, windows, cache.get(*path)) {
                    Ok(data) => Some((path.to_string(), data)),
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordingAudioRanges {
    pub mic: Vec<(usize, usize)>,
    pub system_audio: Vec<(usize, usize)>,
}

fn merge_source_ranges(windows: &mut Vec<(usize, usize)>) {
    const SEEK_PREROLL: usize = 2 * AudioData::SAMPLE_RATE as usize;
    windows.sort_unstable();
    windows.dedup_by(|next, current| {
        if next.0 > current.1.saturating_add(SEEK_PREROLL) {
            return false;
        }
        current.1 = current.1.max(next.1);
        true
    });
}

fn shifted_source_range(
    segment: &cap_project::TimelineSegment,
    offset_secs: f32,
) -> Option<(usize, usize)> {
    if !segment.start.is_finite() || !segment.end.is_finite() || segment.end <= segment.start {
        return None;
    }
    let rate = AudioData::SAMPLE_RATE as f64;
    let start = ((segment.start + f64::from(offset_secs)) * rate)
        .floor()
        .max(0.0) as usize;
    let end = ((segment.end + f64::from(offset_secs)) * rate)
        .ceil()
        .max(0.0) as usize;
    (end > start).then_some((start, end))
}

/// The source sample ranges playback can read for each recording segment. Ranges
/// follow timeline source times rather than output duration, so speed changes do
/// not multiply memory; enhancement margins are included only while processing
/// that needs them is enabled.
pub fn recording_track_ranges(
    project: &ProjectConfiguration,
    repairs: &[SegmentAudioTimingRepair],
) -> Vec<RecordingAudioRanges> {
    let mut ranges = vec![RecordingAudioRanges::default(); repairs.len()];
    if project.audio.mute {
        return ranges;
    }
    let Some(timeline) = &project.timeline else {
        return ranges;
    };

    for segment in &timeline.segments {
        if segment.speed_audio_muted() {
            continue;
        }
        let index = segment.recording_clip as usize;
        let Some(repair) = repairs.get(index) else {
            continue;
        };
        let offsets = project
            .clips
            .iter()
            .find(|clip| clip.index == segment.recording_clip)
            .map(|clip| clip.offsets)
            .unwrap_or_default();
        let target = &mut ranges[index];
        let mut mic_used = false;
        if project.audio.mic_volume_db >= -30.0
            && let Some(mut range) =
                shifted_source_range(segment, offsets.mic + repair.mic_offset_secs)
        {
            mic_used = true;
            let voice_tone = segment_voice_tone(segment).is_some();
            if project.audio.improve || voice_tone {
                let mut before = 0;
                let mut after = 0;
                if project.audio.improve {
                    before += VOICE_PREROLL_SAMPLES;
                    after += VOICE_PREROLL_SAMPLES;
                }
                if voice_tone {
                    before += VOICE_TONE_LOOKBEHIND_SAMPLES;
                    after += VOICE_TONE_LOOKAHEAD_SAMPLES;
                }
                range = (
                    range.0.saturating_sub(before),
                    range.1.saturating_add(after),
                );
            }
            target.mic.push(range);
        }
        if project.audio.improve && mic_used {
            target.mic.push((0, VOICE_PROFILE_SAMPLES));
        }
        if project.audio.system_volume_db >= -30.0
            && let Some(range) = shifted_source_range(
                segment,
                offsets.system_audio + repair.system_audio_offset_secs,
            )
        {
            target.system_audio.push(range);
        }
    }

    for target in &mut ranges {
        merge_source_ranges(&mut target.mic);
        merge_source_ranges(&mut target.system_audio);
    }
    ranges
}

fn decode_ranged_track(
    loader: crate::AudioLoader,
    ranges: Vec<(usize, usize)>,
    previous: Option<Arc<cap_audio::DecodedAudio>>,
    cancel: Option<Arc<AtomicBool>>,
    label: &'static str,
) -> tokio::task::JoinHandle<Option<Arc<cap_audio::DecodedAudio>>> {
    tokio::task::spawn_blocking(move || {
        let ranges = ranges
            .into_iter()
            .map(|(start, end)| start..end)
            .collect::<Vec<_>>();
        match loader.decode_ranges_with_cancel(&ranges, previous.as_deref(), cancel.as_deref()) {
            Ok(audio) => audio,
            Err(_) if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) => None,
            Err(error) => {
                warn!(%error, "Failed to load {label} track; continuing without it");
                None
            }
        }
    })
}

fn joined_track(
    result: Result<Option<Arc<cap_audio::DecodedAudio>>, tokio::task::JoinError>,
    label: &str,
) -> Option<Arc<cap_audio::DecodedAudio>> {
    match result {
        Ok(audio) => audio,
        Err(error) => {
            warn!(%error, "Failed to join {label} decode; continuing without it");
            None
        }
    }
}

pub async fn get_audio_segments_for_project(
    segments: &[SegmentMedia],
    project: &ProjectConfiguration,
    previous: Option<&[AudioSegment]>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Vec<AudioSegment> {
    get_audio_segments_for_project_progressive(segments, project, previous, cancel, None, |_, _| {})
        .await
}

fn recording_decode_order(count: usize, priority: Option<usize>) -> impl Iterator<Item = usize> {
    let priority = priority.filter(|&index| index < count);
    let start = priority.unwrap_or(0);
    (start..count).chain(0..start)
}

pub(crate) async fn get_audio_segments_for_project_progressive(
    segments: &[SegmentMedia],
    project: &ProjectConfiguration,
    previous: Option<&[AudioSegment]>,
    cancel: Option<&Arc<AtomicBool>>,
    priority: Option<usize>,
    mut on_segment: impl FnMut(usize, &AudioSegment),
) -> Vec<AudioSegment> {
    let repairs = segments
        .iter()
        .map(|segment| segment.audio_timing_repair)
        .collect::<Vec<_>>();
    let ranges = recording_track_ranges(project, &repairs);
    let mut out = vec![AudioSegment { tracks: Vec::new() }; segments.len()];

    for index in recording_decode_order(segments.len(), priority) {
        let segment = &segments[index];
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            break;
        }
        let previous_segment = previous.and_then(|segments| segments.get(index));
        let previous_mic = previous_segment.and_then(|segment| {
            segment
                .tracks
                .iter()
                .find(|track| track.is_microphone())
                .map(|track| Arc::clone(track.data()))
        });
        let previous_system = previous_segment.and_then(|segment| {
            segment
                .tracks
                .iter()
                .find(|track| !track.is_microphone())
                .map(|track| Arc::clone(track.data()))
        });
        let mic = decode_ranged_track(
            segment.audio.clone(),
            ranges[index].mic.clone(),
            previous_mic,
            cancel.cloned(),
            "mic audio",
        );
        let system = decode_ranged_track(
            segment.system_audio.clone(),
            ranges[index].system_audio.clone(),
            previous_system,
            cancel.cloned(),
            "system audio",
        );
        let audio = joined_track(mic.await, "mic audio");
        let system_audio = joined_track(system.await, "system audio");
        out[index] = audio_segment_from_decoded(audio, system_audio, segment.audio_timing_repair);
        if !cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            on_segment(index, &out[index]);
        }
    }

    out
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
    fn recording_decode_prioritizes_the_playhead_clip_once() {
        assert_eq!(
            recording_decode_order(4, Some(2)).collect::<Vec<_>>(),
            vec![2, 3, 0, 1]
        );
        assert_eq!(
            recording_decode_order(2, Some(9)).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn ranges_merge_overlaps_repeats_and_gaps_up_to_seek_preroll() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [], "zoomSegments": [],
                "audioSegments": [
                    { "start": 0, "end": 15, "path": "a", "trimStart": 3585 },
                    { "start": 0, "end": 1, "path": "a", "trimStart": 5 },
                    { "start": 0, "end": 2, "path": "a", "trimStart": 1 },
                    { "start": 0, "end": 2, "path": "a" },
                    { "start": 0, "end": 2, "path": "a" },
                    { "start": 0, "end": 1, "path": "a", "trimStart": 8.00002 }
                ]
            }
        }))
        .unwrap();
        let rate = AudioData::SAMPLE_RATE as usize;
        assert_eq!(
            music_track_ranges(&project)["a"],
            [
                (0, 6 * rate),
                (8 * rate + 1, 9 * rate + 1),
                (3585 * rate, 3600 * rate)
            ]
        );
    }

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
            vec![
                ("a.mp3", vec![(rate, 5 * rate)]),
                ("b.mp3", vec![(0, 3 * rate)])
            ]
        );
    }
}

#[cfg(test)]
mod recording_track_range_tests {
    use super::*;

    fn make_project(segment: serde_json::Value) -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [segment],
                "zoomSegments": []
            }
        }))
        .unwrap()
    }

    #[test]
    fn ranges_cover_only_the_edited_source_span() {
        let project = make_project(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 2.0,
            "speedAudioMode": "maintainPitch",
            "start": 120.0,
            "end": 120.5
        }));
        let ranges = recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()]);
        let rate = AudioData::SAMPLE_RATE as usize;
        assert_eq!(ranges[0].mic, [(120 * rate, 120 * rate + rate / 2)]);
        assert_eq!(
            ranges[0].system_audio,
            [(120 * rate, 120 * rate + rate / 2)]
        );
    }

    #[test]
    fn ranges_follow_track_offsets_and_enhancement_context() {
        let mut project = make_project(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 1.0,
            "start": 120.0,
            "end": 120.5
        }));
        project.clips = serde_json::from_value(serde_json::json!([
            { "index": 0, "offsets": { "mic": 0.5, "system_audio": -0.25 } }
        ]))
        .unwrap();
        project.audio.improve = true;
        let ranges = recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()]);
        let rate = AudioData::SAMPLE_RATE as usize;
        let margin = VOICE_PREROLL_SAMPLES;
        assert_eq!(
            ranges[0].mic,
            [
                (0, VOICE_PROFILE_SAMPLES),
                (120 * rate + rate / 2 - margin, 120 * rate + rate + margin)
            ]
        );
        assert_eq!(
            ranges[0].system_audio,
            [(120 * rate - rate / 4, 120 * rate + rate / 4)]
        );
    }

    #[test]
    fn studio_sound_and_voice_eq_margins_accumulate() {
        let mut project = make_project(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 1.0,
            "start": 120.0,
            "end": 120.5
        }));
        project.audio.improve = true;
        project.timeline.as_mut().unwrap().segments[0].voice_eq = Some(
            cap_project::VoiceEq::from_preset(cap_project::VoiceEqPreset::Warm),
        );
        let ranges = recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()]);
        let rate = AudioData::SAMPLE_RATE as usize;
        let before = VOICE_PREROLL_SAMPLES + VOICE_TONE_LOOKBEHIND_SAMPLES;
        let after = VOICE_PREROLL_SAMPLES + VOICE_TONE_LOOKAHEAD_SAMPLES;
        assert_eq!(
            ranges[0].mic,
            [
                (0, VOICE_PROFILE_SAMPLES),
                (120 * rate - before, 120 * rate + rate / 2 + after)
            ]
        );
    }

    #[test]
    fn muted_audio_and_muted_speed_segments_decode_nothing() {
        let segment = serde_json::json!({
            "recordingSegment": 0,
            "timescale": 1.0,
            "start": 0.0,
            "end": 10.0
        });
        let mut project = make_project(segment.clone());
        project.audio.mute = true;
        assert_eq!(
            recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()])[0],
            RecordingAudioRanges::default()
        );

        let mut project = make_project(segment.clone());
        project.audio.improve = true;
        project.audio.mic_volume_db = -60.0;
        let ranges = recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()]);
        assert!(ranges[0].mic.is_empty());
        assert!(!ranges[0].system_audio.is_empty());

        let mut segment = segment;
        segment["speedAudioMode"] = serde_json::json!("mute");
        let project = make_project(segment);
        assert_eq!(
            recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()])[0],
            RecordingAudioRanges::default()
        );

        let project = make_project(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 2.0,
            "start": 0.0,
            "end": 10.0
        }));
        assert_eq!(
            recording_track_ranges(&project, &[SegmentAudioTimingRepair::default()])[0],
            RecordingAudioRanges::default()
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
