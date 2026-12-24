use std::{
    fs,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

use cap_project::{
    CursorEvents, RecordingMeta, StudioRecordingMeta, StudioRecordingStatus, TimelineConfiguration,
    XY,
};
use cap_rendering::ProjectRecordingsMeta;
use clap::Args;
use serde::Serialize;

use crate::{OutputFormat, finish_json, resolve_format, write_json};

#[derive(Args)]
pub struct ActivityArgs {
    project_path: PathBuf,
    #[arg(long, default_value_t = 0.0, help = "First output second to include")]
    from: f64,
    #[arg(long, help = "Exclusive end in output seconds")]
    to: Option<f64>,
    #[arg(long, default_value_t = 0, help = "Skip this many matching clicks")]
    offset: usize,
    #[arg(
        long,
        default_value_t = 100,
        help = "Return 1 to 500 click-down events"
    )]
    limit: usize,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    revision: String,
    duration_seconds: f64,
    tracks: Vec<Track>,
    clicks: Vec<Click>,
    next_offset: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Track {
    recording_segment: usize,
    status: &'static str,
    #[serde(skip)]
    events: Vec<SourceClick>,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct SourceClick {
    source_time: f64,
    button: u8,
    position: Option<XY<f64>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Click {
    time: f64,
    recording_segment: u32,
    clip_index: usize,
    #[serde(flatten)]
    source: SourceClick,
}

impl ActivityArgs {
    pub fn run(self, json: bool) -> Result<(), String> {
        let format = resolve_format(json, self.format);
        finish_json(format, self.read().and_then(|report| write_json(&report)))
    }

    fn read(&self) -> Result<Activity, String> {
        if !self.from.is_finite()
            || self.from < 0.0
            || self.to.is_some_and(|to| !to.is_finite() || to <= self.from)
        {
            return Err(
                "Use a non-negative --from and a later --to, both in finite seconds".into(),
            );
        }
        if !(1..=500).contains(&self.limit) {
            return Err("--limit must be between 1 and 500".into());
        }
        let path = self
            .project_path
            .canonicalize()
            .map_err(|e| format!("Cannot open project: {e}"))?;
        let revision = crate::edit::revision(&path)?;
        let meta = RecordingMeta::load_for_project(&path)
            .map_err(|e| format!("Cannot load recording: {e}"))?;
        let studio = meta
            .studio_meta()
            .ok_or("Instant recordings have no separate cursor track")?;
        if !matches!(studio.status(), StudioRecordingStatus::Complete) {
            return Err("Activity requires a completed Studio recording".into());
        }
        let mut config = meta
            .try_project_config_read_only()
            .map_err(|e| format!("Cannot read project configuration: {e}"))?;
        let needs_alignment = config.clip_alignment_version < cap_project::CLIP_ALIGNMENT_VERSION
            && matches!(studio, StudioRecordingMeta::MultipleSegments { inner }
                if cap_project::late_audio_trim_limits(studio, &vec![0.0; inner.segments.len()])
                    .iter().any(|shift| *shift > 0.0));
        if config.timeline.is_none() || needs_alignment {
            let recordings = ProjectRecordingsMeta::new(&path, studio)?;
            crate::edit::prepare_timeline(&mut config, &meta, studio, &recordings);
        }
        let timeline = config.timeline.as_ref().ok_or("No playable timeline")?;
        let paths = match studio {
            StudioRecordingMeta::SingleSegment { segment } => vec![segment.cursor.as_ref()],
            StudioRecordingMeta::MultipleSegments { inner } => {
                inner.segments.iter().map(|s| s.cursor.as_ref()).collect()
            }
        };
        let mut budget = 256 * 1024 * 1024;
        let tracks: Vec<_> = paths
            .into_iter()
            .enumerate()
            .map(|(recording_segment, cursor)| {
                let (status, events) = match cursor {
                    None => ("notRecorded", Vec::new()),
                    Some(file) => match read_track(&path, &meta.path(file), &mut budget) {
                        Ok(events) => ("available", events),
                        Err(status) => (status, Vec::new()),
                    },
                };
                Track {
                    recording_segment,
                    status,
                    events,
                }
            })
            .collect();
        let (clicks, next_offset) = self.project_clicks(timeline, &tracks)?;
        if crate::edit::revision(&path)? != revision {
            return Err("Project changed while reading activity. Retry project activity".into());
        }
        Ok(Activity {
            revision,
            duration_seconds: timeline.duration(),
            tracks,
            clicks,
            next_offset,
        })
    }

    fn project_clicks(
        &self,
        timeline: &TimelineConfiguration,
        tracks: &[Track],
    ) -> Result<(Vec<Click>, Option<usize>), String> {
        let holds = timeline.hold_windows();
        let output_time = |mut time: f64| {
            for &(start, end) in &holds {
                if time < start {
                    break;
                }
                time += end - start;
            }
            time
        };
        let mut offset = self.offset;
        let mut page = Vec::new();
        let mut pending = Vec::new();
        let mut start = 0.0;
        for (clip_index, clip) in timeline.segments.iter().enumerate() {
            let Some(track) = tracks.get(clip.recording_clip as usize) else {
                return Err(format!("Missing recording segment for clip {clip_index}"));
            };
            let next_start = start + clip.duration()
                - timeline
                    .effective_transition(clip_index + 1)
                    .map_or(0.0, |t| t.duration);
            if !next_start.is_finite() || next_start < start {
                return Err(format!("Invalid timing for clip {clip_index}"));
            }
            let project_time =
                |time: f64| output_time(start + (time - clip.start) / clip.timescale);
            let first = track.events.partition_point(|event| {
                event.source_time < clip.start || project_time(event.source_time) < self.from
            });
            let needed = offset.saturating_add(self.limit - page.len() + 1);
            for source in track.events[first..].iter().take(needed) {
                if source.source_time >= clip.end {
                    break;
                }
                let time = project_time(source.source_time);
                if self.to.is_some_and(|to| time >= to) {
                    break;
                }
                pending.push(Click {
                    time,
                    recording_segment: clip.recording_clip,
                    clip_index,
                    source: *source,
                });
            }
            // Hold back the outgoing side of a transition until its incoming clicks can be merged.
            pending.sort_by(|a, b| a.time.total_cmp(&b.time));
            let ready = if clip_index + 1 == timeline.segments.len() {
                pending.len()
            } else {
                let boundary = output_time(next_start);
                pending.partition_point(|event| event.time < boundary)
            };
            for click in pending.drain(..ready) {
                if offset != 0 {
                    offset -= 1;
                } else if page.len() < self.limit {
                    page.push(click);
                } else {
                    return Ok((page, Some(self.offset.saturating_add(self.limit))));
                }
            }
            start = next_start;
        }
        Ok((page, None))
    }
}

fn read_track(
    project: &Path,
    path: &Path,
    budget: &mut u64,
) -> Result<Vec<SourceClick>, &'static str> {
    let path = path.canonicalize().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "missing",
        _ => "unreadable",
    })?;
    if !path.starts_with(project) || !path.is_file() {
        return Err("unreadable");
    }
    let file = fs::File::open(path).map_err(|_| "unreadable")?;
    let size = file.metadata().map_err(|_| "unreadable")?.len();
    *budget = budget.checked_sub(size).ok_or("tooLarge")?;
    let mut cursor =
        CursorEvents::load_from_reader(BufReader::new(file.take(size))).map_err(|_| "invalid")?;
    cursor.moves.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    let mut events: Vec<_> = cursor
        .clicks
        .iter()
        .filter(|click| click.down && click.time_ms >= 0.0)
        .map(|click| {
            let index = cursor.moves.partition_point(|m| m.time_ms <= click.time_ms);
            let position = cursor.moves[..index]
                .last()
                .filter(|m| (0.0..=1.0).contains(&m.x) && (0.0..=1.0).contains(&m.y))
                .map(|m| XY::new(m.x, m.y));
            SourceClick {
                source_time: click.time_ms / 1000.0,
                button: click.cursor_num,
                position,
            }
        })
        .collect();
    events.sort_by(|a, b| a.source_time.total_cmp(&b.source_time));
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args() -> ActivityArgs {
        ActivityArgs {
            project_path: PathBuf::new(),
            from: 0.0,
            to: None,
            offset: 0,
            limit: 100,
            format: OutputFormat::Json,
        }
    }

    fn track(index: usize, times: &[f64]) -> Track {
        Track {
            recording_segment: index,
            status: "available",
            events: times
                .iter()
                .map(|&source_time| SourceClick {
                    source_time,
                    button: 1,
                    position: None,
                })
                .collect(),
        }
    }

    #[test]
    fn click_times_follow_cuts_speeds_repeats_holds_and_both_sides_of_transitions() {
        let timeline: TimelineConfiguration = serde_json::from_value(json!({
            "segments": [
                {"recordingSegment":0, "start":1, "end":5, "timescale":2},
                {"recordingSegment":1, "start":0, "end":2, "timescale":1},
                {"recordingSegment":0, "start":1, "end":3, "timescale":1}
            ],
            "zoomSegments": [],
            "transitions": [{"segmentIndex":1, "type":"cross-fade", "duration":0.5}],
            "textSegments": [{"start":0.5, "end":1.5, "layout":"fullscreen"}]
        }))
        .unwrap();
        let tracks = [
            track(0, &[0.0, 1.0, 2.0, 4.5, 5.0]),
            track(1, &[0.125, 0.25, 2.0]),
        ];
        let (events, next) = args().project_clicks(&timeline, &tracks).unwrap();
        assert_eq!(next, None);
        assert_eq!(
            events
                .iter()
                .map(|e| (e.time, e.clip_index))
                .collect::<Vec<_>>(),
            [
                (0.0, 0),
                (1.5, 0),
                (2.625, 1),
                (2.75, 0),
                (2.75, 1),
                (4.5, 2),
                (5.5, 2)
            ]
        );
        let mut query = ActivityArgs {
            from: 1.5,
            to: Some(4.5),
            offset: 1,
            limit: 2,
            ..args()
        };
        let (first, next) = query.project_clicks(&timeline, &tracks).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].time, first[1].clip_index), (2.625, 0));
        assert_eq!(next, Some(3));
        query.offset = next.unwrap();
        let (last, next) = query.project_clicks(&timeline, &tracks).unwrap();
        assert_eq!(last.len(), 1);
        assert_eq!((last[0].time, last[0].clip_index), (2.75, 1));
        assert_eq!(next, None);
    }

    #[test]
    fn reports_track_state_and_last_known_source_positions_without_private_input() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let query = ActivityArgs {
            project_path: project.into(),
            ..args()
        };
        let config = json!({"timeline": {
            "segments":[{"start":0,"end":3,"timescale":1}], "zoomSegments":[]
        }})
        .to_string();
        fs::write(project.join("project-config.json"), &config).unwrap();
        let mut meta = json!({"pretty_name":"Test","display":{"path":"display.mp4","fps":30}});
        fs::write(project.join("recording-meta.json"), meta.to_string()).unwrap();
        assert_eq!(query.read().unwrap().tracks[0].status, "notRecorded");
        meta["cursor"] = json!("cursor.json");
        fs::write(project.join("recording-meta.json"), meta.to_string()).unwrap();
        assert_eq!(query.read().unwrap().tracks[0].status, "missing");
        let path = project.join("cursor.json");
        fs::write(&path, b"{").unwrap();
        assert_eq!(query.read().unwrap().tracks[0].status, "invalid");
        let click = |time_ms, down| json!({"time_ms":time_ms,"down":down,"cursor_num":1,"cursor_id":"private","active_modifiers":["private"]});
        let moved = |time_ms, x| json!({"time_ms":time_ms,"x":x,"y":0.4,"cursor_id":"private","active_modifiers":[]});
        fs::write(
            &path,
            json!({
                "clicks":[click(2500,true),click(1000,true),click(1050,false),click(100,true)],
                "moves":[moved(2000,1.1),moved(1000,0.8),moved(200,0.2)]
            })
            .to_string(),
        )
        .unwrap();
        let report = json!(query.read().unwrap());
        assert_eq!(report["tracks"][0]["status"], "available");
        assert_eq!(report["clicks"].as_array().unwrap().len(), 3);
        assert!(report["clicks"][0]["position"].is_null());
        assert_eq!(report["clicks"][1]["position"], json!({"x":0.8,"y":0.4}));
        assert_eq!(report["clicks"][1]["sourceTime"], 1.0);
        assert!(report["clicks"][2]["position"].is_null());
        assert!(!report.to_string().contains("private"));
        assert_eq!(
            fs::read_to_string(project.join("project-config.json")).unwrap(),
            config
        );
    }

    #[test]
    fn malformed_activity_queries_are_rejected_before_opening_the_project() {
        for (from, to, limit) in [
            (-1.0, None, 1),
            (f64::NAN, None, 1),
            (1.0, Some(1.0), 1),
            (0.0, Some(f64::INFINITY), 1),
            (0.0, None, 0),
            (0.0, None, 501),
        ] {
            let result = ActivityArgs {
                from,
                to,
                limit,
                ..args()
            }
            .read();
            assert!(result.err().unwrap().contains("--"));
        }
    }
}
