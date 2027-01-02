use std::collections::{HashMap, HashSet};

use cap_project::{
    BackgroundSource, CaptionSegment, CaptionWord, ClipTransitionType, MAX_CAPTION_WORD_DURATION,
    ProjectConfiguration, TimelineConfiguration, ZoomMode, caption_text_from_words,
};
use serde_json::{Value, json};

use super::effects::TIMELINE_TRACKS;

fn keys(input: &Value, output: &Value, path: &str) -> Result<(), String> {
    if let Some(fields) = input.as_object() {
        for (name, value) in fields {
            let next = format!("{path}.{name}");
            keys(
                value,
                output
                    .get(name)
                    .ok_or_else(|| format!("Unknown field {next}"))?,
                &next,
            )?;
        }
    } else if let Some(items) = input.as_array() {
        for (index, value) in items.iter().enumerate() {
            keys(value, &output[index], &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

pub(super) fn tagged_fields(document: &Value, config: &ProjectConfiguration) -> Result<(), String> {
    if let Some(source) = document.pointer("/background/source") {
        keys(
            source,
            &json!(config.background.source),
            "background.source",
        )?;
    }
    if let Some(timeline) = &config.timeline {
        for (index, style) in timeline.style_segments.iter().enumerate() {
            if let Some(background) = &style.overrides.background {
                let source = &document["timeline"]["styleSegments"][index]["overrides"]["background"]
                    ["source"];
                keys(
                    source,
                    &json!(background.source),
                    &format!("styleSegments[{index}].overrides.background.source"),
                )?;
            }
        }
    }
    if let Some(markers) = document.get("markers") {
        let entries = markers.as_array().ok_or("markers must be an array")?;
        if entries.len() != config.markers.len() {
            return Err("Invalid marker. Supply id, recordingSegment and time".into());
        }
        for (i, entry) in entries.iter().enumerate() {
            if let Some(unknown) = entry.as_object().and_then(|fields| {
                fields.keys().find(|name| {
                    !matches!(
                        name.as_str(),
                        "id" | "recordingSegment" | "time" | "label" | "color"
                    )
                })
            }) {
                return Err(format!("Unknown field markers[{i}].{unknown}"));
            }
        }
    }
    Ok(())
}

fn check_source(source: &BackgroundSource) -> Result<(), String> {
    let color = |value: &[u16; 3]| value.iter().all(|channel| *channel <= 255);
    match source {
        BackgroundSource::Color { value, .. } if !color(value) => {
            Err("RGB channels must be 0 to 255".into())
        }
        BackgroundSource::Gradient { from, to, .. } if !color(from) || !color(to) => {
            Err("RGB channels must be 0 to 255".into())
        }
        _ => Ok(()),
    }
}

fn caption_key(text: &str) -> String {
    let tokens = text
        .split_whitespace()
        .map(|word| CaptionWord {
            text: word.to_owned(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    caption_text_from_words(&tokens)
}

fn same_caption_text(left: &str, right: &str) -> bool {
    left == right || caption_key(left) == caption_key(right)
}

fn timed_captions_by_text(segments: &[CaptionSegment]) -> HashMap<String, Vec<&CaptionSegment>> {
    let mut by_text = HashMap::<_, Vec<_>>::new();
    for segment in segments.iter().filter(|segment| !segment.words.is_empty()) {
        by_text
            .entry(caption_key(&segment.text))
            .or_default()
            .push(segment);
    }
    by_text
}

fn reconcile_caption_words(
    index: usize,
    previous: &CaptionSegment,
    caption: &mut CaptionSegment,
    supplied_words: bool,
    timeline: &TimelineConfiguration,
    display_durations: &[f64],
) -> Result<(), String> {
    if previous.words.is_empty()
        || !(same_caption_text(&previous.text, &caption.text)
            || same_caption_text(&caption_text_from_words(&previous.words), &caption.text))
    {
        return Ok(());
    }
    if !supplied_words {
        caption.words.clone_from(&previous.words);
        if caption.start != previous.start {
            caption.words[0].start = caption.start;
        }
        if caption.end != previous.end {
            let last = caption.words.len() - 1;
            caption.words[last].end = caption.end;
        }
    }
    let word_end = |word: &CaptionWord| word.end.min(word.start + MAX_CAPTION_WORD_DURATION);
    let same_tokens = previous.words.len() == caption.words.len()
        && previous
            .words
            .iter()
            .zip(&caption.words)
            .all(|(old, new)| old.text.trim() == new.text.trim());
    if same_tokens
        && previous.recording_clip == caption.recording_clip
        && previous
            .words
            .iter()
            .zip(&caption.words)
            .all(|(old, new)| old.start <= new.start && word_end(new) <= word_end(old))
    {
        return Ok(());
    }

    // Check each occurrence separately. A full take can be followed by a repeat
    // of just its tail, where flattening the original caption would leak cut words.
    for clip in &timeline.segments {
        let recording = clip.recording_clip as usize;
        let offset: f64 = display_durations.iter().take(recording).sum();
        let overlaps = |start: f32, end: f32, tied: Option<u32>| {
            let clip_end = if let Some(tied) = tied {
                if tied != clip.recording_clip {
                    return false;
                }
                clip.end
            } else if recording + 1 < display_durations.len() {
                clip.end.min(display_durations[recording])
            } else {
                clip.end
            };
            f64::from(start) < offset + clip_end && f64::from(end) > offset + clip.start
        };
        let newly_visible = previous.words.iter().enumerate().any(|(i, old)| {
            if overlaps(old.start, word_end(old), previous.recording_clip) {
                return false;
            }
            if same_tokens {
                let new = &caption.words[i];
                overlaps(new.start, word_end(new), caption.recording_clip)
            } else {
                overlaps(caption.start, caption.end, caption.recording_clip)
            }
        });
        if newly_visible {
            if !same_tokens && !caption.words.is_empty() {
                let visible_text = |segment: &CaptionSegment| {
                    caption_text_from_words(segment.words.iter().filter(|word| {
                        overlaps(word.start, word_end(word), segment.recording_clip)
                    }))
                };
                if visible_text(previous) == visible_text(caption) {
                    continue;
                }
            }
            return Err(format!(
                "captions.segments[{index}] would reveal words from a cut. Keep their original timings or replace the caption with the intended visible text"
            ));
        }
    }
    Ok(())
}

fn caption_words(
    index: usize,
    caption: &CaptionSegment,
    previous: Option<&CaptionSegment>,
) -> Result<(), String> {
    let (Some(first), Some(last)) = (caption.words.first(), caption.words.last()) else {
        return Ok(());
    };
    let rendered_text = caption_text_from_words(&caption.words);
    let same_wording = previous.filter(|old| {
        (old.text == caption.text || same_caption_text(&caption.text, &rendered_text))
            && old.words.len() == caption.words.len()
            && old
                .words
                .iter()
                .zip(&caption.words)
                .all(|(a, b)| a.text == b.text)
    });
    if same_wording.is_some_and(|old| {
        old.start == caption.start
            && old.end == caption.end
            && old
                .words
                .iter()
                .zip(&caption.words)
                .all(|(a, b)| a.start == b.start && a.end == b.end)
    }) {
        return Ok(());
    }
    if same_wording.is_none() && !same_caption_text(&caption.text, &rendered_text) {
        return Err(format!(
            "captions.segments[{index}].words would override the supplied text. Supply matching words or omit them"
        ));
    }
    let rendered_end = last.end.min(last.start + MAX_CAPTION_WORD_DURATION);
    if (caption.start - first.start).abs() > 0.001
        || (caption.end - rendered_end).abs() > 0.001
        || caption.words.iter().any(|word| {
            !(word.start >= caption.start - 0.001
                && word.start < word.end
                && word.end <= caption.end + 0.001)
        })
    {
        return Err(format!(
            "captions.segments[{index}].words would override the supplied time range. Supply matching word timings or split the caption"
        ));
    }
    Ok(())
}

pub(super) fn check(
    document: &Value,
    original: &ProjectConfiguration,
    config: &mut ProjectConfiguration,
    durations: &[f64],
    display_durations: &[f64],
    caption_sources: &[Option<CaptionSegment>],
) -> Result<(), String> {
    let timeline = config
        .timeline
        .as_ref()
        .ok_or("A Studio timeline is required")?;
    if timeline.segments.is_empty() {
        return Err("The timeline must contain at least one clip".into());
    }
    if let Some(visuals) = &config.audio_visuals {
        let color = visuals.color.trim().trim_start_matches('#');
        if !matches!(color.len(), 3 | 6) || !color.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("audioVisuals.color must be a hex color such as #3775E4".into());
        }
        if visuals.size != visuals.clamped_size() {
            return Err("audioVisuals.size must be between 0.2 and 1".into());
        }
    }
    let mut clip_indices = HashSet::new();
    for (index, clip) in config.clips.iter().enumerate() {
        if clip.index as usize >= durations.len() || !clip_indices.insert(clip.index) {
            return Err(format!(
                "clips[{index}].index must identify a unique recording segment"
            ));
        }
    }
    check_source(&config.background.source)?;
    if let Some(crop) = &config.background.crop
        && (crop.size.x == 0 || crop.size.y == 0)
    {
        return Err("Crop width and height must be positive".into());
    }
    if !(0.0..=1.0).contains(&config.cursor.motion_blur) {
        return Err("motionBlur must be between 0 and 1".into());
    }
    for (index, clip) in timeline.segments.iter().enumerate() {
        let duration = durations.get(clip.recording_clip as usize).ok_or_else(|| {
            format!(
                "segments[{index}] references missing recordingSegment {}",
                clip.recording_clip
            )
        })?;
        let speed = document["timeline"]["segments"][index]["timescale"]
            .as_f64()
            .unwrap_or_default();
        if !(0.25..=8.0).contains(&speed) {
            return Err(format!(
                "segments[{index}].timescale must be between 0.25 and 8"
            ));
        }
        if clip.voice_eq.is_some_and(|eq| eq != eq.sanitized()) {
            return Err(format!(
                "segments[{index}].voiceEq is out of range. See project effects --track voiceEq"
            ));
        }
        if clip.volume.is_some_and(|v| !(0.0..=2.0).contains(&v)) {
            return Err(format!("segments[{index}].volume must be between 0 and 2"));
        }
        if !(0.0 <= clip.start && clip.start < clip.end && clip.end <= duration + 0.001) {
            return Err(format!(
                "segments[{index}] must satisfy 0 <= start < end <= source duration ({duration}s)"
            ));
        }
    }
    if let Some(transitions) = document["timeline"]["transitions"].as_array() {
        if transitions.len() != timeline.transitions.len() {
            return Err("Use one transition per segmentIndex".into());
        }
        for (index, entry) in transitions.iter().enumerate() {
            for key in ["type", "effect"] {
                if let Some(value) = entry.get(key)
                    && value
                        .as_str()
                        .and_then(ClipTransitionType::from_wire_name)
                        .is_none()
                {
                    return Err(format!(
                        "Unknown transitions[{index}].{key}. See project effects --track transitions"
                    ));
                }
            }
        }
    }
    for transition in &timeline.transitions {
        let index = transition.segment_index;
        if timeline
            .effective_transition(index as usize)
            .is_none_or(|actual| (actual.duration - transition.duration).abs() > 1e-9)
        {
            return Err(format!(
                "Invalid transition at segmentIndex {index}. Use a boundary between two clips and at most half the shorter clip's duration"
            ));
        }
    }
    let duration = timeline.duration();
    if !duration.is_finite() || duration <= 0.0 || duration > f64::from(u32::MAX) / 60.0 {
        return Err("Timeline has an invalid duration".into());
    }
    for &name in TIMELINE_TRACKS {
        if matches!(name, "segments" | "transitions" | "captionSegments") {
            continue;
        }
        let Some(items) = document["timeline"][name].as_array() else {
            continue;
        };
        for (index, item) in items.iter().enumerate() {
            let start = item["start"].as_f64().unwrap_or_default();
            let end = item["end"].as_f64().unwrap_or_default();
            if !(0.0 <= start && start < end && end <= duration + 0.001) {
                return Err(format!(
                    "{name}[{index}] must satisfy 0 <= start < end <= output duration ({duration}s)"
                ));
            }
        }
    }
    for (i, zoom) in timeline.zoom_segments.iter().enumerate() {
        for key in ["inSpeed", "outSpeed"] {
            if let Some(value) = document["timeline"]["zoomSegments"][i].get(key)
                && value.as_f64().is_none_or(|speed| {
                    !(cap_project::ZoomSegment::TRANSITION_SPEED_MIN
                        ..=cap_project::ZoomSegment::TRANSITION_SPEED_MAX)
                        .contains(&speed)
                })
            {
                return Err(format!(
                    "zoomSegments[{i}].{key} must be between 0.25 and 4"
                ));
            }
        }
        if zoom.amount <= 0.0
            || matches!(zoom.mode, ZoomMode::Manual { x, y } if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y))
        {
            return Err(format!(
                "zoomSegments[{i}] needs a positive amount and normalized coordinates"
            ));
        }
    }
    for (i, mask) in timeline.mask_segments.iter().enumerate() {
        if mask.size.x <= 0.0 || mask.size.y <= 0.0 || !(0.0..=1.0).contains(&mask.opacity) {
            return Err(format!(
                "maskSegments[{i}] requires positive size and opacity from 0 to 1"
            ));
        }
    }
    let mut ids = HashSet::new();
    for (index, marker) in config.markers.iter().enumerate() {
        if marker.id.is_empty()
            || !ids.insert(&marker.id)
            || document["markers"][index]["time"]
                .as_f64()
                .is_none_or(|time| time < 0.0)
            || durations
                .get(marker.recording_clip as usize)
                .is_none_or(|duration| marker.time > *duration)
        {
            return Err(format!(
                "markers[{index}] requires a unique id and a valid source time"
            ));
        }
    }
    if let Some(captions) = &mut config.captions {
        if !captions.source_timed {
            return Err(
                "captions.sourceTimed is managed by Cap. Use source seconds for caption edits"
                    .into(),
            );
        }
        let originals = original
            .captions
            .as_ref()
            .map(|data| data.segments.as_slice())
            .unwrap_or_default();
        let previous = originals
            .iter()
            .map(|segment| (segment.id.as_str(), segment))
            .collect::<HashMap<_, _>>();
        let mut by_text = None;
        let mut ids = HashSet::new();
        let source_duration = durations.iter().sum::<f64>() as f32;
        for (i, caption) in captions.segments.iter_mut().enumerate() {
            if caption.id.is_empty()
                || !ids.insert(caption.id.clone())
                || !(0.0 <= caption.start
                    && caption.start < caption.end
                    && caption.end <= source_duration + 0.001)
            {
                return Err(format!(
                    "captions.segments[{i}] requires a unique id and a valid source range"
                ));
            }
            let raw = document["captions"]["segments"][i]
                .as_object()
                .ok_or_else(|| format!("captions.segments[{i}] must be an object"))?;
            let by_id = previous.get(caption.id.as_str()).copied();
            let overlaps =
                |old: &CaptionSegment| old.start < caption.end && caption.start < old.end;
            let prior = if by_id.is_some_and(|old| {
                same_caption_text(&old.text, &caption.text)
                    && ((old.start == caption.start && old.end == caption.end)
                        || (!old.words.is_empty() && overlaps(old)))
            }) {
                by_id
            } else {
                let mut candidates = by_text
                    .get_or_insert_with(|| timed_captions_by_text(originals))
                    .get(&caption_key(&caption.text))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|old| overlaps(old));
                let matched = candidates.next();
                if candidates.next().is_some() {
                    return Err(format!(
                        "captions.segments[{i}] matches multiple timed captions. Keep the original caption id"
                    ));
                }
                matched.or(by_id)
            };
            if let Some(old) = prior
                && !raw.contains_key("recordingSegment")
            {
                caption.recording_clip = old.recording_clip;
            }
            let source = caption_sources.get(i).and_then(Option::as_ref);
            let mut supplied_words = raw.contains_key("words");
            for previous in [source, prior].into_iter().flatten() {
                reconcile_caption_words(
                    i,
                    previous,
                    caption,
                    supplied_words,
                    timeline,
                    display_durations,
                )?;
                supplied_words = true;
            }
            if let Some(recording) = caption.recording_clip
                && recording as usize >= display_durations.len()
                && by_id.is_none_or(|old| json!(old) != json!(caption))
            {
                return Err(format!(
                    "captions.segments[{i}] references missing recordingSegment {recording}"
                ));
            }
            caption_words(i, caption, prior)?;
        }
    }
    Ok(())
}
