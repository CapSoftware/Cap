//! Export oracle: every exported frame must show exactly the source frames
//! the reference model computes, for both streams, on every decoder.

mod common;

use cap_project::{ProjectConfiguration, SceneMode, SceneSegment, XY};
use cap_verify::{
    catalog,
    fixture::FixtureSpec,
    report::{self, Case, Tier},
};
use common::{Decoder, ExportRun, Format};

struct Variant {
    edit: &'static str,
    apply: fn(&mut ProjectConfiguration),
}

fn no_edit(_: &mut ProjectConfiguration) {}

fn case_id(fixture: &str, edit: &str, format: Format, fps: u32, decoder: Decoder) -> String {
    let format = match format {
        Format::Mp4 => "mp4",
        Format::Mp4Turbo {
            failing_chunk: None,
            ..
        } => "mp4-turbo",
        Format::Mp4Turbo { .. } => "mp4-turbo-fallback",
        Format::Gif => "gif",
        Format::Mov => "mov",
    };
    format!("export/{fixture}/{edit}/{format}{fps}/{}", decoder.label())
}

/// Exports `spec` with each edit, format, rate and decoder and checks every
/// frame. With `determinism`, the first combination is exported twice and
/// the decoded pictures must be identical.
fn run(
    spec: FixtureSpec,
    variants: &[Variant],
    formats: &[(Format, u32)],
    decoders: &[Decoder],
    resolution: (u32, u32),
    determinism: bool,
) -> Vec<String> {
    run_project(
        common::project(&spec),
        variants,
        formats,
        decoders,
        resolution,
        determinism,
    )
}

fn run_project(
    project: common::Project,
    variants: &[Variant],
    formats: &[(Format, u32)],
    decoders: &[Decoder],
    resolution: (u32, u32),
    determinism: bool,
) -> Vec<String> {
    let rt = common::runtime();
    let mut failures = Vec::new();
    for variant in variants {
        for &(format, fps) in formats {
            for &decoder in decoders {
                let id = case_id(&project.name, variant.edit, format, fps, decoder);
                if !report::selected(&id) {
                    continue;
                }
                let mut config = project.config();
                (variant.apply)(&mut config);
                let model = project.model(&config);
                let Some(mut case) = common::begin(&id, &project, decoder) else {
                    continue;
                };
                let dir = common::scratch_dir(&id);
                let ext = match format {
                    Format::Gif => "gif",
                    Format::Mov => "mov",
                    Format::Mp4 | Format::Mp4Turbo { .. } => "mp4",
                };
                let run = ExportRun {
                    custom_bpp: None,
                    fps,
                    resolution,
                    format,
                    decoder,
                };
                rt.block_on(common::probe_decoders(&mut case, &project, decoder));
                let first = dir.path().join(format!("a.{ext}"));
                match rt.block_on(common::export(&project, config.clone(), &run, &first)) {
                    Err(e) => case.problem("error", format!("export failed: {e}")),
                    Ok(path) => {
                        let frames =
                            common::read_output(&path, Some(&|i| model.expect(i as u32, fps)));
                        common::check_sequence(
                            &mut case,
                            &model,
                            &frames,
                            fps,
                            format != Format::Mov,
                        );
                        common::check_presentation(
                            &mut case,
                            &config,
                            &frames,
                            &path,
                            fps,
                            matches!(format, Format::Mp4 | Format::Mp4Turbo { .. }),
                        );
                        if matches!(format, Format::Mp4 | Format::Mp4Turbo { .. }) {
                            common::check_faststart(&mut case, &path);
                        }
                        if determinism {
                            let first = Export {
                                x264: x264_output(format, &path),
                                hashes: frames.iter().map(|f| f.hash).collect(),
                            };
                            check_determinism(
                                &mut case,
                                &rt,
                                (&project, &config, &run),
                                dir.path(),
                                ext,
                                first,
                            );
                        }
                    }
                }
                if let Err(message) = report::settle(case) {
                    failures.push(message);
                }
            }
        }
    }
    failures
}

struct Export {
    x264: bool,
    hashes: Vec<u64>,
}

fn x264_output(format: Format, path: &std::path::Path) -> bool {
    matches!(format, Format::Mp4 | Format::Mp4Turbo { .. }) && common::written_by_x264(path)
}

fn encoder_name(x264: bool) -> &'static str {
    if x264 {
        "libx264"
    } else {
        "the default encoder"
    }
}

/// Exports again and requires the same decoded pictures. When the hardware
/// encoder fails mid-export, the MP4 export starts over on libx264
/// (`cap_export::mp4`), whose pictures differ from the hardware encoder's.
/// Only two exports written by the same encoder are compared: after a
/// mismatch one more export is made, and two of the three share an encoder.
fn check_determinism(
    case: &mut Case,
    rt: &tokio::runtime::Runtime,
    (project, config, run): (&common::Project, &ProjectConfiguration, &ExportRun),
    dir: &std::path::Path,
    ext: &str,
    first: Export,
) {
    let mut exports = vec![first];
    for name in ["b", "c"] {
        let out = dir.join(format!("{name}.{ext}"));
        let path = match rt.block_on(common::export(project, config.clone(), run, &out)) {
            Ok(path) => path,
            Err(e) => {
                case.problem("error", format!("export {name} failed: {e}"));
                return;
            }
        };
        let again = Export {
            x264: x264_output(run.format, &path),
            hashes: common::read_output(&path, None)
                .iter()
                .map(|f| f.hash)
                .collect(),
        };
        if let Some(earlier) = exports.iter().find(|e| e.x264 == again.x264) {
            compare_exports(case, &earlier.hashes, &again.hashes);
            return;
        }
        case.note(format!(
            "export {name} was written by {}, export a by {}: exporting once more",
            encoder_name(again.x264),
            encoder_name(exports[0].x264)
        ));
        exports.push(again);
    }
}

fn compare_exports(case: &mut Case, frames: &[u64], again: &[u64]) {
    let differing: Vec<usize> = frames
        .iter()
        .zip(again)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect();
    if differing.is_empty() && frames.len() == again.len() {
        return;
    }
    case.count("nondeterministic", "frames", differing.len() as f64);
    case.measure(
        "nondeterministic",
        "length-difference",
        again.len() as f64 - frames.len() as f64,
    );
    for &i in &differing {
        case.measure("nondeterministic", "frame", i as f64);
    }
    case.problem(
        "nondeterministic",
        format!(
            "nondeterministic: {} of {} frames differ between two exports (first {:?})",
            differing.len(),
            frames.len(),
            &differing[..differing.len().min(5)]
        ),
    );
}

const RES: (u32, u32) = (480, 270);

fn cuts_speeds_reorder(config: &mut ProjectConfiguration) {
    common::set_cuts(
        config,
        &[
            (0.5, 2.0, 1.0),
            (2.5, 4.0, 2.0),
            (1.0, 2.0, 0.5),
            (4.0, 5.8, 1.5),
        ],
    );
}

fn transition(config: &mut ProjectConfiguration) {
    common::set_cuts(config, &[(0.0, 2.5, 1.0), (3.5, 6.0, 1.0)]);
    common::add_transition(config, 1, 0.4);
}

fn camera_hidden(config: &mut ProjectConfiguration) {
    config.camera.hide = true;
}

fn hide_camera_scene(config: &mut ProjectConfiguration) {
    config
        .timeline
        .as_mut()
        .expect("timeline")
        .scene_segments
        .push(SceneSegment {
            start: 2.0,
            end: 4.0,
            mode: SceneMode::HideCamera,
            split_layout: None,
            transition_in: 0.3,
            transition_out: 0.3,
        });
}

/// A camera offset the user set on the clip (not auto-calculated): the camera
/// shows the frame `0.3 s` later than the screen's.
fn camera_user_offset(config: &mut ProjectConfiguration) {
    match config.clips.iter_mut().find(|c| c.index == 0) {
        Some(clip) => {
            clip.offsets.camera = 0.3;
            clip.offsets_auto_calculated = false;
        }
        None => config.clips.push(cap_project::ClipConfiguration {
            index: 0,
            offsets: cap_project::ClipOffsets {
                camera: 0.3,
                ..Default::default()
            },
            offsets_auto_calculated: false,
        }),
    }
}

#[test]
fn camera_offset() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::basic(report::tier()),
        &[Variant {
            edit: "camera-user-offset",
            apply: camera_user_offset,
        }],
        &[(Format::Mp4, 30)],
        &Decoder::all(),
        RES,
        false,
    ));
    common::assert_passed(failures);
}

#[test]
fn basic() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::basic(report::tier()),
        &[
            Variant {
                edit: "full",
                apply: no_edit,
            },
            Variant {
                edit: "cuts-speeds-reorder",
                apply: cuts_speeds_reorder,
            },
            Variant {
                edit: "transition",
                apply: transition,
            },
            Variant {
                edit: "camera-hidden",
                apply: camera_hidden,
            },
            Variant {
                edit: "hide-camera-scene",
                apply: hide_camera_scene,
            },
        ],
        &[(Format::Mp4, 30), (Format::Mp4, 60)],
        &Decoder::all(),
        RES,
        false,
    ));
    common::assert_passed(failures);
}

/// The turbo export split into three chunks, so chunk seams land inside
/// cuts, speed changes, transitions, scene changes and held frames.
#[test]
fn turbo() {
    let turbo = Format::Mp4Turbo {
        chunks: 3,
        failing_chunk: None,
    };
    let fallback = Format::Mp4Turbo {
        chunks: 3,
        failing_chunk: Some(2),
    };
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::basic(report::tier()),
        &[
            Variant {
                edit: "full",
                apply: no_edit,
            },
            Variant {
                edit: "cuts-speeds-reorder",
                apply: cuts_speeds_reorder,
            },
            Variant {
                edit: "transition",
                apply: transition,
            },
            Variant {
                edit: "hide-camera-scene",
                apply: hide_camera_scene,
            },
        ],
        &[(turbo, 30), (turbo, 60)],
        &Decoder::all(),
        RES,
        false,
    ));
    failures.extend(run(
        catalog::vfr_holds(report::tier()),
        &[Variant {
            edit: "full",
            apply: no_edit,
        }],
        &[(turbo, 60)],
        &Decoder::all(),
        RES,
        false,
    ));
    failures.extend(run(
        catalog::basic(report::tier()),
        &[Variant {
            edit: "cuts-speeds-reorder",
            apply: cuts_speeds_reorder,
        }],
        &[(fallback, 30)],
        &[Decoder::Default],
        RES,
        false,
    ));
    failures.extend(turbo_cancellation());
    common::assert_passed(failures);
}

fn turbo_spool_files() -> Vec<std::path::PathBuf> {
    std::fs::read_dir(std::env::temp_dir())
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("cap-turbo-"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Stopping a turbo export from the progress callback or the user's cancel
/// flag ends every chunk, leaves no output and removes the chunk spools. A
/// destination that appears while turbo runs is left alone, whether turbo
/// then finishes or fails: the export fails rather than falling back to a
/// standard export that would overwrite it.
fn turbo_cancellation() -> Vec<String> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let spec = catalog::vfr_holds(report::tier());
    let decoder = if cfg!(target_os = "windows") {
        Decoder::Ffmpeg
    } else {
        Decoder::Default
    };
    let mut failures = Vec::new();
    for mode in ["progress", "flag", "taken", "taken-failed"] {
        let id = format!(
            "export/{}/turbo-cancel-{mode}/{}",
            spec.name,
            decoder.label()
        );
        if !report::selected(&id) {
            continue;
        }
        let project = common::project(&spec);
        let Some(mut case) = common::begin(&id, &project, decoder) else {
            continue;
        };
        let dir = common::scratch_dir(&id);
        let out = dir.path().join("cancelled.mp4");
        let spools_before = turbo_spool_files();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let taken = out.clone();
        let result = common::runtime().block_on(async {
            let mut base = cap_export::ExporterBase::builder(project.path.clone())
                .with_config(project.config())
                .with_force_ffmpeg_decoder(decoder == Decoder::Ffmpeg)
                .with_output_path(out.clone())
                .build_for_mp4(cancel)
                .await
                .map_err(|e| format!("exporter build: {e}"))?;
            if mode == "taken-failed" {
                base.fail_turbo_chunk(2);
            }
            cap_export::mp4::Mp4ExportSettings {
                fps: 60,
                resolution_base: XY::new(RES.0, RES.1),
                compression: cap_export::mp4::ExportCompression::Social,
                custom_bpp: None,
                force_ffmpeg_decoder: decoder == Decoder::Ffmpeg,
                optimize_filesize: false,
            }
            .export_prepared_turbo(
                base,
                cap_export::mp4::turbo::TurboOptions {
                    chunks: Some(3),
                    strict: !mode.starts_with("taken"),
                },
                move |frame| {
                    if mode.starts_with("taken") {
                        if !taken.exists() {
                            let _ = std::fs::write(&taken, "taken");
                        }
                        return true;
                    }
                    if frame < 60 {
                        return true;
                    }
                    if mode == "flag" {
                        flag.store(true, Ordering::Relaxed);
                        return true;
                    }
                    false
                },
            )
            .await
        });
        if mode.starts_with("taken") {
            if result.is_ok() || result.as_ref().map_err(String::as_str) == Err("Export cancelled")
            {
                case.problem("error", format!("taken destination returned {result:?}"));
            }
            if std::fs::read(&out).ok().as_deref() != Some(&b"taken"[..]) {
                case.problem("error", "export overwrote a destination created meanwhile");
            }
        } else {
            if result.as_ref().map_err(String::as_str) != Err("Export cancelled") {
                case.problem("error", format!("cancelled export returned {result:?}"));
            }
            if out.exists() {
                case.problem("error", "cancelled export left an output file");
            }
        }
        let leftover: Vec<_> = turbo_spool_files()
            .into_iter()
            .filter(|path| !spools_before.contains(path))
            .collect();
        if !leftover.is_empty() {
            case.problem(
                "error",
                format!("cancelled export left spools {leftover:?}"),
            );
        }
        if let Err(message) = report::settle(case) {
            failures.push(message);
        }
    }
    failures
}

#[test]
fn gif() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::basic(report::tier()),
        &[Variant {
            edit: "cuts-speeds-reorder",
            apply: cuts_speeds_reorder,
        }],
        &[(Format::Gif, 15)],
        &[Decoder::Default],
        (320, 180),
        false,
    ));
    common::assert_passed(failures);
}

#[test]
fn vfr_holds() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::vfr_holds(report::tier()),
        &[Variant {
            edit: "full",
            apply: no_edit,
        }],
        &[(Format::Mp4, 30), (Format::Mp4, 60)],
        &Decoder::all(),
        RES,
        false,
    ));
    common::assert_passed(failures);
}

/// Long recordings with a jittery ~12 fps camera at 30 fps nominal exported
/// at 60 fps: the camera must never run ahead of the screen.
#[test]
fn jitter_camera() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::jitter_camera(report::tier()),
        &[Variant {
            edit: "full",
            apply: no_edit,
        }],
        &[(Format::Mp4, 60)],
        &Decoder::all(),
        RES,
        report::tier() == Tier::Full,
    ));
    common::assert_passed(failures);
}

fn backward_jumps(config: &mut ProjectConfiguration) {
    common::set_cuts(
        config,
        &[(5.0, 35.0, 1.0), (44.0, 50.0, 1.0), (28.0, 45.0, 1.0)],
    );
}

/// Play past a long hold, elsewhere, then jump back into the hold.
#[test]
fn backward_hold() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::backward_hold(report::tier()),
        &[Variant {
            edit: "backward-jumps",
            apply: backward_jumps,
        }],
        &[(Format::Mp4, 30), (Format::Mp4, 60)],
        &Decoder::all(),
        RES,
        false,
    ));
    common::assert_passed(failures);
}

#[test]
fn start_offsets() {
    let mut failures: Vec<String> = Vec::new();
    for spec in [
        catalog::late_camera(report::tier()),
        catalog::early_camera(report::tier()),
        catalog::camera_pts_late(report::tier()),
    ] {
        failures.extend(run(
            spec,
            &[Variant {
                edit: "full",
                apply: no_edit,
            }],
            &[(Format::Mp4, 30)],
            &Decoder::all(),
            RES,
            false,
        ));
    }
    common::assert_passed(failures);
}

#[test]
fn multi_segment() {
    let mut failures: Vec<String> = Vec::new();
    failures.extend(run(
        catalog::multi_segment(report::tier()),
        &[Variant {
            edit: "full",
            apply: no_edit,
        }],
        &[(Format::Mp4, 30)],
        &Decoder::all(),
        RES,
        true,
    ));
    common::assert_passed(failures);
}

fn across_segments(config: &mut ProjectConfiguration) {
    common::set_clip_cuts(
        config,
        &[(0, 0.5, 3.0, 1.0), (1, 0.5, 2.5, 1.0), (0, 3.5, 5.5, 1.5)],
    );
}

#[test]
#[ignore]
fn prepare_recorded_fixtures() {
    common::recorded(&catalog::recorded_studio(report::tier()));
    for spec in catalog::instant_variants(report::tier()) {
        cap_verify::fixture::ensure_fixture_keyed(spec.cache_key(), |dir| {
            common::runtime().block_on(cap_verify::pipeline::record_instant(&spec, dir))
        })
        .expect("instant fixture");
    }
}

/// A Studio project recorded through the real recording pipeline.
#[test]
fn recorded_studio() {
    let failures = run_project(
        common::recorded(&catalog::recorded_studio(report::tier())),
        &[
            Variant {
                edit: "full",
                apply: no_edit,
            },
            Variant {
                edit: "across-segments",
                apply: across_segments,
            },
        ],
        &[(Format::Mp4, 30), (Format::Mp4, 60)],
        &Decoder::all(),
        RES,
        false,
    );
    common::assert_passed(failures);
}

/// The recorded Studio fixture against what its sources emitted (the
/// generator's truth): every emitted screen and camera frame must be in the
/// files. The export cases above take their truth from those files, so a
/// recording that lost its start or its final frames would otherwise only
/// shorten their model.
#[test]
fn recorded_studio_coverage() {
    let id = "export/rec-studio/recording/emitted-frames";
    if !report::selected(id) {
        return;
    }
    let spec = catalog::recorded_studio(report::tier());
    let project = common::recorded(&spec);
    let mut case = Case::new(id);
    for (i, segment) in spec.segments.iter().enumerate() {
        let truth = project.truth.segments.get(i);
        for (name, video, track) in [
            ("screen", Some(&segment.screen), truth.map(|t| &t.screen)),
            (
                "camera",
                segment.camera.as_ref(),
                truth.and_then(|t| t.camera.as_ref()),
            ),
        ] {
            let Some(video) = video else {
                continue;
            };
            let emitted = video
                .delivery
                .slots(video.fps, segment.duration - video.start_delay);
            let recorded: std::collections::BTreeSet<u32> = track
                .map(|t| t.frames.iter().map(|f| f.index).collect())
                .unwrap_or_default();
            let missing: Vec<u32> = emitted
                .iter()
                .filter(|slot| !recorded.contains(slot))
                .copied()
                .collect();
            if missing.is_empty() {
                case.note(format!(
                    "segment {i} {name}: all {} emitted frames recorded",
                    emitted.len()
                ));
            } else {
                case.count(
                    "frames-missing",
                    &format!("{name}-frames"),
                    missing.len() as f64,
                );
                case.problem(
                    "frames-missing",
                    format!(
                        "segment {i} {name}: {} of {} emitted frames are not in the recording (first {:?}, last {:?})",
                        missing.len(),
                        emitted.len(),
                        &missing[..missing.len().min(6)],
                        missing.last()
                    ),
                );
            }
        }
    }
    common::finish(case);
}

/// Instant mode: the finalised `output.mp4` is the deliverable. Every
/// emitted screen frame must appear once, in order, on its own timing, and
/// every audio marker must be present, within 5 ms of the screen.
#[test]
fn instant_output() {
    let mut failures = Vec::new();
    for spec in catalog::instant_variants(report::tier()) {
        if let Some(failure) = instant_case(spec) {
            failures.push(failure);
        }
    }
    common::assert_passed(failures);
}

fn instant_case(spec: cap_verify::pipeline::InstantSpec) -> Option<String> {
    use cap_verify::{fixture, pipeline};
    let id = format!("export/{}/output/mp4/native", spec.name);
    if !report::selected(&id) {
        return None;
    }
    common::init();
    let record = || {
        fixture::ensure_fixture_keyed(spec.cache_key(), |dir| {
            common::runtime().block_on(pipeline::record_instant(&spec, dir))
        })
        .expect("instant fixture")
    };
    let mut case = Case::new(&id);
    let start = case.checkpoint();
    let stall = check_instant_output(&mut case, &record());
    // A frame the test emitter itself handed over late was lost to a stalled
    // machine while the fixture was recorded, and every later read of that
    // fixture would fail the same way: record it once more. Content missing
    // with the emitter on time is the recorder's and is reported.
    if let Some(stall) = stall {
        let first = case.problems[start.problems()..].join("; ");
        case.rollback(start);
        fixture::discard_keyed(&spec.cache_key());
        case.note(match stall {
            Stall::Lost { slot, late } => format!(
                "{RERECORDED}: slot {slot} missing, test emitter {:.2} ms late there; first recording: {first}",
                late * 1e3
            ),
            Stall::WithDrift { slot, late, spread } => format!(
                "{RERECORDED} ({WITH_DRIFT}): slot {slot} missing, test emitter {:.2} ms late there, video timing spread {:.2} ms; first recording: {first}",
                late * 1e3,
                spread * 1e3
            ),
        });
        // One re-record only: the second recording reports whatever it shows.
        let _ = check_instant_output(&mut case, &record());
    }
    report::settle(case).err()
}

/// Note prefix of a case that passed or failed on a second recording of its
/// fixture; the job summary counts them.
const RERECORDED: &str = "re-recorded fixture";

/// Reason added to [`RERECORDED`] when the stall also brought a timing drift.
const WITH_DRIFT: &str = "stall with timing drift";

/// Frames before the first missing slot needed to show the timing agreed
/// before the stall.
const MIN_FRAMES_BEFORE_HOLE: usize = 3;

/// Why an Instant fixture may be recorded once more.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stall {
    /// Lost content was all the first check found.
    Lost { slot: u32, late: f64 },
    /// Lost content plus a timing drift the same stall explains.
    WithDrift { slot: u32, late: f64, spread: f64 },
}

/// Besides lost content, what the first check of a recording found.
#[derive(Clone, Copy, Debug, PartialEq)]
enum OtherProblems {
    None,
    TimestampsOnly,
    More,
}

/// Whether a recording may be put down to a stalled test emitter: every
/// missing screen slot is explained by the stall ([`stalled_slot`]), and the
/// only other problem, if any, is a timing drift that (a) sits on frames at
/// or after the first missing slot (frames before it agree within half a
/// frame) and (b) is smaller than the emitter's own lateness there.
fn stall_decision(
    emitted: &cap_verify::pipeline::Emitted,
    missing: &[u32],
    timed: &[(u32, f64)],
    other: OtherProblems,
) -> Option<Stall> {
    let (slot, late) = stalled_slot(emitted, missing)?;
    match other {
        OtherProblems::None => Some(Stall::Lost { slot, late }),
        OtherProblems::More => None,
        OtherProblems::TimestampsOnly => {
            let spread = |v: &mut dyn Iterator<Item = f64>| {
                let (lo, hi) = v.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                    (lo.min(x), hi.max(x))
                });
                hi - lo
            };
            let before: Vec<f64> = timed
                .iter()
                .filter(|(s, _)| *s < slot)
                .map(|(_, o)| *o)
                .collect();
            if before.len() < MIN_FRAMES_BEFORE_HOLE {
                return None;
            }
            let half_frame = 0.5 / f64::from(emitted.fps);
            let before_spread = spread(&mut before.iter().copied());
            let before_lo = before.iter().copied().fold(f64::INFINITY, f64::min);
            // A late emitter can only push later frames later; a frame timed
            // earlier than the ones before the hole is the recorder's.
            let none_early = timed
                .iter()
                .filter(|(s, _)| *s >= slot)
                .all(|(_, o)| *o >= before_lo - half_frame);
            let all_spread = spread(&mut timed.iter().map(|(_, o)| *o));
            (before_spread <= half_frame && none_early && all_spread < late).then_some(
                Stall::WithDrift {
                    slot,
                    late,
                    spread: all_spread,
                },
            )
        }
    }
}

#[test]
fn instant_fixture_records_again_after_a_stall_with_timing_drift() {
    use cap_verify::pipeline::Emitted;
    let emitted = |late_slot: Option<u32>, late: f64| Emitted {
        screen: (0..120).map(|i| (i, f64::from(i) / 30.0)).collect(),
        fps: 30,
        screen_ready: (0..120)
            .map(|i| {
                let delay = if Some(i) == late_slot { late } else { 0.001 };
                (i, f64::from(i) / 30.0 + delay)
            })
            .collect(),
        screen_sent: (0..120).map(|i| (i, f64::from(i) / 30.0 + 0.002)).collect(),
        ..Default::default()
    };
    // Frames 18..=26 lost; frames from 27 on timed 28.9 ms late.
    let missing: Vec<u32> = (18..=26).collect();
    let drift_after = |shift_from: u32, by: f64| -> Vec<(u32, f64)> {
        (0..120)
            .filter(|s| !missing.contains(s))
            .map(|s| (s, if s >= shift_from { by } else { 0.0 }))
            .collect()
    };
    let stalled = |s: u32| {
        let mut e = emitted(None, 0.0);
        for slot in &missing {
            e.screen_ready[*slot as usize].1 += if *slot == s { 0.273 } else { 0.020 };
        }
        e
    };
    let decide =
        |e: &Emitted, timed: &[(u32, f64)], other| stall_decision(e, &missing, timed, other);
    // A proven stall with a drift after the hole, smaller than its lateness.
    assert!(matches!(
        decide(
            &stalled(18),
            &drift_after(27, 0.0289),
            OtherProblems::TimestampsOnly
        ),
        Some(Stall::WithDrift { slot: 18, .. })
    ));
    // The same drift with the emitter on time reports.
    assert_eq!(
        decide(
            &emitted(None, 0.0),
            &drift_after(27, 0.0289),
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // A drift larger than the emitter's lateness reports.
    assert_eq!(
        decide(
            &stalled(18),
            &drift_after(27, 0.300),
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // A drift that starts before the hole reports.
    assert_eq!(
        decide(
            &stalled(18),
            &drift_after(5, 0.0289),
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // Frames after the hole timed early: a late emitter cannot do that.
    assert_eq!(
        decide(
            &stalled(18),
            &drift_after(27, -0.0333),
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // A drift exactly as large as the emitter's lateness reports.
    let (_, late) = stalled_slot(&stalled(18), &missing).expect("stall");
    assert_eq!(
        decide(
            &stalled(18),
            &drift_after(27, late),
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // Too few frames before the hole to show they agreed: reports.
    let early_missing: Vec<u32> = (2..=10).collect();
    let mut early = emitted(None, 0.0);
    for slot in &early_missing {
        early.screen_ready[*slot as usize].1 += 0.273;
    }
    let early_timed: Vec<(u32, f64)> = (0..120)
        .filter(|s| !early_missing.contains(s))
        .map(|s| (s, if s > 10 { 0.0289 } else { 0.0 }))
        .collect();
    assert_eq!(
        stall_decision(
            &early,
            &early_missing,
            &early_timed,
            OtherProblems::TimestampsOnly
        ),
        None
    );
    // Two stalled holes with the drift after the first still record again.
    let two_holes: Vec<u32> = (18..=20).chain(40..=42).collect();
    let mut both = emitted(None, 0.0);
    for slot in &two_holes {
        both.screen_ready[*slot as usize].1 += 0.273;
    }
    let both_timed: Vec<(u32, f64)> = (0..120)
        .filter(|s| !two_holes.contains(s))
        .map(|s| (s, if s > 20 { 0.0289 } else { 0.0 }))
        .collect();
    assert!(matches!(
        stall_decision(
            &both,
            &two_holes,
            &both_timed,
            OtherProblems::TimestampsOnly
        ),
        Some(Stall::WithDrift { slot: 18, .. })
    ));
    // Lost content alone keeps the plain stall; any other problem reports.
    assert!(matches!(
        decide(&stalled(18), &drift_after(27, 0.0), OtherProblems::None),
        Some(Stall::Lost { slot: 18, .. })
    ));
    assert_eq!(
        decide(&stalled(18), &drift_after(27, 0.0289), OtherProblems::More),
        None
    );
    // A hole at the very start leaves no frame before it to compare: reports.
    let start_missing: Vec<u32> = (0..=8).collect();
    let mut at_start = emitted(None, 0.0);
    for slot in &start_missing {
        at_start.screen_ready[*slot as usize].1 += 0.273;
    }
    let timed_after: Vec<(u32, f64)> = (9..120).map(|s| (s, 0.0289)).collect();
    assert_eq!(
        stall_decision(
            &at_start,
            &start_missing,
            &timed_after,
            OtherProblems::TimestampsOnly
        ),
        None
    );
}

/// When every missing screen slot sits at or next to a slot whose frame the
/// test emitter had ready more than half a frame late (a starved test
/// runtime), the first missing slot and the worst such lateness in seconds.
/// A slot counts only when the emitter was free to be on time: the previous
/// slot's hand-over had returned by this slot's planned time, so lateness
/// left over from a recorder blocking its queue is never counted.
fn stalled_slot(emitted: &cap_verify::pipeline::Emitted, missing: &[u32]) -> Option<(u32, f64)> {
    let half_frame = 0.5 / f64::from(emitted.fps);
    let planned = |slot: u32| emitted.screen.iter().find(|e| e.0 == slot).map(|e| e.1);
    let free_at = |slot: u32, planned: f64| {
        emitted
            .screen_sent
            .iter()
            .filter(|(sent_slot, _)| *sent_slot < slot)
            .max_by_key(|(sent_slot, _)| *sent_slot)
            .is_none_or(|&(_, sent)| sent <= planned)
    };
    let late_near = |slot: u32| {
        emitted
            .screen_ready
            .iter()
            .filter(|(ready_slot, _)| ready_slot.abs_diff(slot) <= 1)
            .filter_map(|&(ready_slot, ready)| {
                let planned = planned(ready_slot)?;
                free_at(ready_slot, planned).then_some(ready - planned)
            })
            .filter(|late| *late > half_frame)
            .max_by(f64::total_cmp)
    };
    let mut worst: Option<f64> = None;
    for &slot in missing {
        let late = late_near(slot)?;
        worst = Some(worst.map_or(late, |w| w.max(late)));
    }
    Some((*missing.first()?, worst?))
}

#[test]
fn instant_fixture_records_again_only_after_a_late_emitter() {
    use cap_verify::pipeline::Emitted;
    let emitted = |late_slot: u32, late: f64| Emitted {
        screen: (0..120).map(|i| (i, f64::from(i) / 30.0)).collect(),
        fps: 30,
        screen_ready: (0..120)
            .map(|i| {
                let delay = if i == late_slot { late } else { 0.001 };
                (i, f64::from(i) / 30.0 + delay)
            })
            .collect(),
        screen_sent: (0..120).map(|i| (i, f64::from(i) / 30.0 + 0.002)).collect(),
        ..Default::default()
    };
    let slot = |e: &Emitted, missing: &[u32]| stalled_slot(e, missing).map(|(slot, _)| slot);
    assert_eq!(slot(&emitted(18, 0.026), &[18]), Some(18));
    assert_eq!(slot(&emitted(17, 0.026), &[18]), Some(18));
    assert_eq!(slot(&emitted(18, 0.010), &[18]), None);
    assert_eq!(slot(&emitted(10, 0.026), &[18]), None);
    assert_eq!(slot(&emitted(18, 0.026), &[]), None);
    // A loss the stall does not explain keeps the first recording's report.
    assert_eq!(slot(&emitted(18, 0.026), &[18, 90]), None);
    // Only the frame being ready late counts: a late hand-over (a recorder
    // whose queue was full) is the recorder's.
    let mut queued = emitted(0, 0.0);
    queued.screen_sent[18].1 += 0.026;
    assert_eq!(slot(&queued, &[18]), None);
    // Slot 18 ready late only because slot 17's hand-over was still blocked
    // on the recorder's queue past slot 18's planned time: the recorder's.
    let mut blocked = emitted(18, 0.026);
    blocked.screen_sent[17].1 = 18.0 / 30.0 + 0.020;
    assert_eq!(slot(&blocked, &[18]), None);
    // The first slot has no previous hand-over and counts.
    assert_eq!(slot(&emitted(0, 0.026), &[0]), Some(0));
}

/// Checks an Instant fixture's output and returns the stall that explains what
/// it found, if any (see [`stall_decision`]).
fn check_instant_output(case: &mut Case, dir: &std::path::Path) -> Option<Stall> {
    use cap_verify::{
        audio_code::{self, AudioSource},
        media,
        pipeline::Emitted,
        video_code::{self, StreamKind},
    };
    // Problems that are content lost and nothing else (missing frames,
    // audio markers missing with none unexpected); only those may be put
    // down to a stalled emitter.
    let first_problem = case.problems.len();
    let mut lost_only = 0;
    let emitted: Emitted = serde_json::from_str(
        &std::fs::read_to_string(dir.join("verify-emitted.json")).expect("emitted"),
    )
    .expect("emitted json");
    let output = dir.join("content/output.mp4");
    let mut frames = Vec::new();
    media::decode_video(&output, |p| {
        frames.push((
            p.pts_secs,
            video_code::read_stream(&p.view(), StreamKind::Screen),
        ))
    })
    .expect("decode instant output");
    let shown: Vec<(f64, u32)> = frames
        .iter()
        .filter_map(|(pts, r)| r.marker().map(|m| (*pts, m.index)))
        .collect();
    if shown.len() != frames.len() {
        case.count("unreadable", "frames", (frames.len() - shown.len()) as f64);
        case.problem(
            "unreadable",
            format!(
                "{} of {} frames unreadable",
                frames.len() - shown.len(),
                frames.len()
            ),
        );
    }
    let emitted_slots: Vec<u32> = emitted.screen.iter().map(|e| e.0).collect();
    let shown_slots: Vec<u32> = shown.iter().map(|s| s.1).collect();
    let missing: Vec<u32> = emitted_slots
        .iter()
        .filter(|s| !shown_slots.contains(s))
        .copied()
        .collect();
    let repeated: Vec<u32> = shown_slots
        .windows(2)
        .filter(|w| w[1] <= w[0])
        .map(|w| w[1])
        .collect();
    // Frames missing from the file: content, never excused by the machine
    // (`dropped` is the real-time playback class).
    if !missing.is_empty() {
        case.count("frames-missing", "frames", missing.len() as f64);
        case.problem(
            "frames-missing",
            format!(
                "{} emitted frames missing from the output (first {:?})",
                missing.len(),
                &missing[..missing.len().min(8)]
            ),
        );
        lost_only += 1;
    }
    if !repeated.is_empty() {
        case.count("stale", "frames", repeated.len() as f64);
        case.problem(
            "stale",
            format!(
                "{} frames repeated or out of order (first {:?})",
                repeated.len(),
                &repeated[..repeated.len().min(8)]
            ),
        );
    }
    // Frames within the start gate's margin have no recorded emit time and
    // are not timed.
    let timed: Vec<(u32, f64)> = shown
        .iter()
        .filter_map(|&(pts, slot)| {
            emitted
                .screen
                .iter()
                .find(|e| e.0 == slot)
                .map(|e| (slot, pts - e.1))
        })
        .collect();
    let video_offsets: Vec<f64> = timed.iter().map(|(_, offset)| *offset).collect();
    let spread = |v: &[f64]| {
        let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        hi - lo
    };
    let median = |v: &[f64]| {
        let mut v = v.to_vec();
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
    };
    let frame = 1.0 / f64::from(emitted.fps);
    if video_offsets.is_empty() {
        case.count("frames-missing", "frames", emitted_slots.len() as f64);
        case.problem(
            "frames-missing",
            "no emitted screen frame identified in the output",
        );
        lost_only += 1;
        case.unobserved("timestamps", "no emitted screen frame identified");
        case.unobserved("sync-mic", "no emitted screen frame identified");
        case.unobserved("sync-system", "no emitted screen frame identified");
    }
    let video_spread = spread(&video_offsets);
    case.note(format!("video timing spread {:.2} ms", video_spread * 1e3));
    let late = emitted
        .screen_sent
        .iter()
        .filter_map(|&(slot, sent)| {
            let planned = emitted.screen.iter().find(|e| e.0 == slot)?.1;
            Some((slot, sent - planned))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((slot, late)) = late {
        case.note(format!(
            "test emitter at most {:.2} ms late (slot {slot})",
            late * 1e3
        ));
    }
    let mut timestamps_problems = 0;
    if !video_offsets.is_empty() && video_spread > frame / 2.0 {
        timestamps_problems += 1;
        case.measure(
            "timestamps",
            "spread-ms",
            (video_spread * 1e4).round() / 10.0,
        );
        case.problem(
            "timestamps",
            format!(
                "video frame times drift by {:.1} ms against emission (allowed {:.1})",
                video_spread * 1e3,
                frame / 2.0 * 1e3
            ),
        );
    }
    let audio = media::decode_audio(&output, None).expect("decode instant audio");
    let mono = audio.mono();
    for source in [AudioSource::Mic, AudioSource::System] {
        let expected: Vec<(u32, f64)> = emitted
            .audio
            .iter()
            .filter(|e| e.0 == source)
            .map(|e| (e.1, e.2))
            .collect();
        if expected.is_empty() {
            continue;
        }
        // Each source is its own class, so a silenced mic cannot hide behind
        // a known system-audio loss (or the other way round).
        let audio_class = format!("audio-{}", source.name());
        let sync_class = format!("sync-{}", source.name());
        // Markers are matched by their decoded identity anywhere in the
        // track, so an arbitrarily large A/V offset is still measured.
        let found = audio_code::locate_markers(&mono, audio.sample_rate, source);
        let mut offsets = Vec::new();
        let mut absent = Vec::new();
        for &(index, t) in &expected {
            match found.iter().find(|f| f.index == Some(index)) {
                Some(f) => offsets.push(f.time_secs + audio.start_secs - t),
                None => absent.push(index),
            }
        }
        let extra = found.len().saturating_sub(expected.len() - absent.len());
        if !absent.is_empty() || extra > 0 {
            let undecoded = found.iter().filter(|f| f.index.is_none()).count();
            case.count(&audio_class, "missing", absent.len() as f64);
            case.count(&audio_class, "unexpected", extra as f64);
            if extra == 0 {
                lost_only += 1;
            }
            case.problem(
                &audio_class,
                format!(
                    "{}: {} markers missing (first {:?}), {} unexpected ({} chirps without a decodable identity)",
                    source.name(),
                    absent.len(),
                    &absent[..absent.len().min(5)],
                    extra,
                    undecoded
                ),
            );
            let listed: Vec<String> = found
                .iter()
                .take(16)
                .map(|f| {
                    format!(
                        "{:.4}s {} corr {:.2} gain {:.3}",
                        f.time_secs + audio.start_secs,
                        f.index.map_or("undecoded".to_string(), |i| format!("#{i}")),
                        f.correlation,
                        f.gain
                    )
                })
                .collect();
            case.note(format!(
                "{} chirps found: [{}]; expected {:?}",
                source.name(),
                listed.join(", "),
                expected
                    .iter()
                    .map(|&(i, t)| format!("#{i} {t:.4}s"))
                    .collect::<Vec<_>>()
            ));
        }
        // Chirps whose payload was damaged can still be identified by the
        // schedule's timing pattern, so a large offset stays measurable.
        let chirps: Vec<f64> = found
            .iter()
            .filter(|f| f.index.is_none())
            .map(|f| f.time_secs + audio.start_secs)
            .collect();
        if let Some(pattern) = audio_code::identify_by_schedule(&expected, &chirps, 0.002) {
            let mut added = 0;
            for (index, time) in pattern {
                if absent.contains(&index)
                    && let Some(&(_, t)) = expected.iter().find(|e| e.0 == index)
                {
                    offsets.push(time - t);
                    added += 1;
                }
            }
            case.note(format!(
                "{}: {added} markers without a decodable identity identified by their timing pattern",
                source.name()
            ));
            if !absent.is_empty() {
                // Markers whose chirp is there but whose payload is damaged
                // (the audio itself survived) versus markers that are gone.
                case.count(
                    &audio_class,
                    "lost",
                    absent.len().saturating_sub(added) as f64,
                );
            }
        } else if !absent.is_empty() {
            case.count(&audio_class, "lost", absent.len() as f64);
        }
        if offsets.is_empty() {
            case.unobserved(
                &sync_class,
                format!(
                    "{}: none of the {} expected markers was identified in the output",
                    source.name(),
                    expected.len()
                ),
            );
            continue;
        }
        if video_offsets.is_empty() {
            continue;
        }
        let av = median(&offsets) - median(&video_offsets);
        case.note(format!(
            "{}: {} markers, spread {:.2} ms, A/V offset {:+.2} ms",
            source.name(),
            offsets.len(),
            spread(&offsets) * 1e3,
            av * 1e3
        ));
        eprintln!(
            "[cap-verify] instant {}: spread {:.2} ms, A/V {:+.2} ms",
            source.name(),
            spread(&offsets) * 1e3,
            av * 1e3
        );
        if spread(&offsets) > 0.005 {
            case.measure(
                &audio_class,
                "drift-ms",
                (spread(&offsets) * 1e4).round() / 10.0,
            );
            case.problem(
                &audio_class,
                format!(
                    "{} marker timing drifts by {:.2} ms",
                    source.name(),
                    spread(&offsets) * 1e3
                ),
            );
        }
        if av.abs() > 0.005 {
            case.measure(&sync_class, "offset-ms", (av * 1e4).round() / 10.0);
            case.problem(
                &sync_class,
                format!("{} is {:+.1} ms off the screen", source.name(), av * 1e3),
            );
        }
    }
    let other = match case.problems.len() - first_problem - lost_only {
        0 => OtherProblems::None,
        n if n == timestamps_problems => OtherProblems::TimestampsOnly,
        _ => OtherProblems::More,
    };
    stall_decision(&emitted, &missing, &timed, other)
}

/// ProRes MOV export.
#[test]
fn mov() {
    let failures = run(
        catalog::basic(report::tier()),
        &[Variant {
            edit: "cuts-speeds-reorder",
            apply: cuts_speeds_reorder,
        }],
        &[(Format::Mov, 30)],
        &[Decoder::Default],
        RES,
        false,
    );
    common::assert_passed(failures);
}

fn short_cut(config: &mut ProjectConfiguration) {
    common::set_cuts(config, &[(1.0, 2.5, 1.0), (4.0, 5.0, 2.0)]);
}

/// 4K output (sources upscaled): the full-size encode and render path.
#[test]
fn uhd() {
    let (formats, decoders): (&[(Format, u32)], Vec<Decoder>) = match report::tier() {
        Tier::Fast => (&[(Format::Mp4, 30)], vec![Decoder::Default]),
        Tier::Full => (&[(Format::Mp4, 30), (Format::Mp4, 60)], Decoder::all()),
    };
    let failures = run(
        catalog::basic(report::tier()),
        &[Variant {
            edit: "uhd-short-cut",
            apply: short_cut,
        }],
        formats,
        &decoders,
        (3840, 2160),
        false,
    );
    common::assert_passed(failures);
}

/// Fixed aspect ratios (Wide, Vertical, Square, Classic, Tall): the frame is
/// the crop's longer side (relative to the aspect) with the other side
/// derived from the aspect, rounded up to even numbers. It must hold the
/// exact aspect-fit size (never smaller, or the picture is squeezed into a
/// frame that is too small) and be at most 2 px larger on each side.
#[test]
fn aspect_frame_size() {
    use cap_project::AspectRatio;
    use cap_rendering::{ProjectUniforms, RenderOptions};
    let id = "export/frame-size/aspect-ratios";
    if !report::selected(id) {
        return;
    }
    let mut case = Case::new(id);
    let mut checked = 0;
    let mut wrong = Vec::new();
    for (w, h) in [
        (1000u32, 700u32),
        (1512, 982),
        (1920, 1080),
        (1081, 1919),
        (333, 777),
        (2559, 1599),
        (1470, 956),
        (3024, 1964),
    ] {
        for (aspect, ratio) in [
            (AspectRatio::Wide, 16.0 / 9.0),
            (AspectRatio::Vertical, 9.0 / 16.0),
            (AspectRatio::Square, 1.0),
            (AspectRatio::Classic, 4.0 / 3.0),
            (AspectRatio::Tall, 3.0 / 4.0),
        ] {
            let mut config = cap_verify::fixture::verification_project_config();
            config.aspect_ratio = Some(aspect.clone());
            config.background.padding = 0.0;
            config.background.crop = None;
            let options = RenderOptions {
                camera_size: None,
                screen_size: cap_project::XY::new(w, h),
                preserve_screen_alpha: false,
            };
            let (bw, bh) = ProjectUniforms::get_base_size(&options, &config);
            let (fw, fh) = (f64::from(w), f64::from(h));
            let (ew, eh) = if fw / fh > ratio {
                (fw, fw / ratio)
            } else {
                (fh * ratio, fh)
            };
            checked += 1;
            let fits = |got: u32, exact: f64| {
                got % 2 == 0 && f64::from(got) >= exact - 1e-6 && f64::from(got) < exact + 2.0
            };
            if !fits(bw, ew) || !fits(bh, eh) {
                wrong.push(format!(
                    "{w}x{h} at {aspect:?}: frame {bw}x{bh}, exact fit {ew:.2}x{eh:.2}"
                ));
            }
        }
    }
    if wrong.is_empty() {
        case.note(format!("{checked} crop sizes and aspect ratios"));
    } else {
        case.problem(
            "frame-size",
            format!(
                "{} of {checked} frames are not the smallest even size holding the aspect fit: {}",
                wrong.len(),
                wrong[..wrong.len().min(4)].join("; ")
            ),
        );
    }
    common::finish(case);
}

#[derive(Clone, Copy, Debug)]
struct MeasuredColour {
    ycbcr: [f64; 3],
    space: ffmpeg::util::color::Space,
    range: ffmpeg::util::color::Range,
}

/// Measured minus expected (Y, Cb, Cr) code values for `rgb` encoded the way
/// the stream's colour tag says (BT.709 unless tagged BT.601; limited range
/// unless tagged full), the way players decode it.
fn colour_error(colour: &MeasuredColour, rgb: [u8; 3]) -> [f64; 3] {
    use ffmpeg::util::color::{Range, Space};
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.0);
    let (kr, kb) = if matches!(colour.space, Space::BT470BG | Space::SMPTE170M) {
        (0.299, 0.114)
    } else {
        (0.2126, 0.0722)
    };
    let y = kr * r + (1.0 - kr - kb) * g + kb * b;
    let (cb, cr) = ((b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr)));
    let expected = if colour.range == Range::JPEG {
        [255.0 * y, 128.0 + 255.0 * cb, 128.0 + 255.0 * cr]
    } else {
        [16.0 + 219.0 * y, 128.0 + 224.0 * cb, 128.0 + 224.0 * cr]
    };
    [0, 1, 2].map(|k| colour.ycbcr[k] - expected[k])
}

/// Mean code values and tag of a rectangle (fractions of the picture).
fn rect_colour(
    frame: &ffmpeg::frame::Video,
    view: &impl cap_verify::video_code::PixelSource,
    rect: [f64; 4],
) -> Option<MeasuredColour> {
    if !matches!(
        frame.format(),
        ffmpeg::format::Pixel::YUV420P | ffmpeg::format::Pixel::NV12
    ) {
        return None;
    }
    let (w, h) = (view.width() as f64, view.height() as f64);
    let (x0, x1) = ((rect[0] * w) as usize, (rect[2] * w) as usize);
    let (y0, y1) = ((rect[1] * h) as usize, (rect[3] * h) as usize);
    let mut sum = [0.0; 3];
    let mut n = 0.0;
    for y in y0..y1.max(y0 + 1) {
        for x in x0..x1.max(x0 + 1) {
            let (cb, cr) = view.chroma(x, y);
            sum[0] += view.luma(x, y);
            sum[1] += cb + 128.0;
            sum[2] += cr + 128.0;
            n += 1.0;
        }
    }
    Some(MeasuredColour {
        ycbcr: sum.map(|v| v / n),
        space: frame.color_space(),
        range: frame.color_range(),
    })
}

/// Allowed error of a flat background (code values): luma level, chroma.
const COLOUR_LEVEL_TOLERANCE: f64 = 4.0;
const COLOUR_MATRIX_TOLERANCE: f64 = 2.0;

/// Colour fidelity of pixels the renderer generates in RGB (the background):
/// a flat background must decode, under the stream's own colour tag (what
/// players use), to the configured colour. Red separates BT.601 from BT.709
/// (about 13 luma and 9 chroma code values apart); black and white sit at
/// the ends of the limited range (Y 16 and 235, neutral chroma) under every
/// matrix, so they pin the range independently of the matrix question.
#[test]
fn colour() {
    use cap_project::BackgroundSource;
    use cap_verify::media;
    let spec = catalog::basic(report::tier());
    let mut failures = Vec::new();
    for (name, background) in [
        ("colour-red", [220u8, 40, 40]),
        ("colour-black", [0, 0, 0]),
        ("colour-white", [255, 255, 255]),
    ] {
        let id = case_id(&spec.name, name, Format::Mp4, 30, Decoder::Default);
        if !report::selected(&id) {
            continue;
        }
        let project = common::project(&spec);
        let mut config = project.config();
        config.background.source = BackgroundSource::Color {
            value: background.map(u16::from),
            alpha: 255,
        };
        config.background.padding = 40.0;
        let Some(mut case) = common::begin(&id, &project, Decoder::Default) else {
            continue;
        };
        common::runtime().block_on(common::probe_decoders(
            &mut case,
            &project,
            Decoder::Default,
        ));
        let dir = common::scratch_dir(&id);
        let run = ExportRun {
            custom_bpp: None,
            fps: 30,
            resolution: RES,
            format: Format::Mp4,
            decoder: Decoder::Default,
        };
        let out = dir.path().join("a.mp4");
        match common::runtime().block_on(common::export(&project, config, &run, &out)) {
            Err(e) => case.problem("error", format!("export failed: {e}")),
            Ok(path) => {
                let mut errors = Vec::new();
                let mut index = 0usize;
                let decoded = media::decode_video(&path, |picture| {
                    let i = index;
                    index += 1;
                    if i % 10 != 0 {
                        return;
                    }
                    let view = picture.view();
                    if let Some(colour) =
                        rect_colour(&picture.frame, &view, [0.01, 0.01, 0.06, 0.06])
                    {
                        errors.push((i, colour_error(&colour, background), colour));
                    }
                });
                if let Err(e) = decoded {
                    case.problem("error", format!("decode: {e:?}"));
                }
                if errors.is_empty() {
                    case.problem("error", "no YUV frames to measure");
                }
                for (_, e, _) in errors
                    .iter()
                    .filter(|(_, e, _)| e[0].abs() > COLOUR_LEVEL_TOLERANCE)
                {
                    case.measure("colour-level", "luma", e[0]);
                }
                for (_, e, _) in errors
                    .iter()
                    .filter(|(_, e, _)| e[1].abs().max(e[2].abs()) > COLOUR_MATRIX_TOLERANCE)
                {
                    case.measure("colour-matrix", "cb", e[1]);
                    case.measure("colour-matrix", "cr", e[2]);
                }
                if let Some((i, [dy, _, _], colour)) = errors
                    .iter()
                    .find(|(_, e, _)| e[0].abs() > COLOUR_LEVEL_TOLERANCE)
                {
                    case.problem(
                        "colour-level",
                        format!(
                            "background luma off by {dy:+.1} code values (Y {:.1}) for the stream's {:?} {:?} tag (frame {i})",
                            colour.ycbcr[0], colour.space, colour.range
                        ),
                    );
                }
                if let Some((i, [_, dcb, dcr], colour)) = errors
                    .iter()
                    .find(|(_, e, _)| e[1].abs().max(e[2].abs()) > COLOUR_MATRIX_TOLERANCE)
                {
                    case.problem(
                        "colour-matrix",
                        format!(
                            "background chroma off by Cb {dcb:+.1} Cr {dcr:+.1} for the stream's {:?} tag (frame {i})",
                            colour.space
                        ),
                    );
                }
                if let Some((_, e, colour)) = errors.first() {
                    case.note(format!(
                        "frame 0: Y {:.1} Cb {:.1} Cr {:.1} ({:?} {:?}), error {:+.1} {:+.1} {:+.1}",
                        colour.ycbcr[0],
                        colour.ycbcr[1],
                        colour.ycbcr[2],
                        colour.space,
                        colour.range,
                        e[0],
                        e[1],
                        e[2]
                    ));
                }
            }
        }
        if let Err(message) = report::settle(case) {
            failures.push(message);
        }
    }
    common::assert_passed(failures);
}

/// Background crop: the export must show the cropped part of the screen.
/// Frame identity alone cannot see a crop (the code is still readable when
/// the crop is ignored), so the screen code's square is located in every
/// tenth frame (the low-chroma block inside the screen's key region) and
/// must sit where the crop puts it.
#[test]
fn crop() {
    use cap_project::Crop;
    use cap_verify::{
        media,
        video_code::{self, PixelSource, StreamKind},
    };
    let spec = catalog::basic(report::tier());
    let id = case_id(&spec.name, "crop", Format::Mp4, 30, Decoder::Default);
    if !report::selected(&id) {
        return;
    }
    let project = common::project(&spec);
    let (src_w, src_h) = (f64::from(catalog::SCREEN_W), f64::from(catalog::SCREEN_H));
    let crop = Crop {
        position: XY::new(20, 10),
        size: XY::new(256, 144),
    };
    let mut config = project.config();
    config.camera.hide = true;
    config.background.crop = Some(crop.clone());
    let model = project.model(&config);
    let mut case = Case::new(&id);
    let dir = common::scratch_dir(&id);
    let run = ExportRun {
        custom_bpp: None,
        fps: 30,
        resolution: RES,
        format: Format::Mp4,
        decoder: Decoder::Default,
    };
    let out = dir.path().join("a.mp4");
    match common::runtime().block_on(common::export(&project, config.clone(), &run, &out)) {
        Err(e) => case.problem("error", format!("export failed: {e}")),
        Ok(path) => {
            let mut frames = Vec::new();
            let (cx0, cy0) = (f64::from(crop.position.x), f64::from(crop.position.y));
            let (cw, ch) = (f64::from(crop.size.x), f64::from(crop.size.y));
            let side = StreamKind::Screen.code_side_fraction() * src_h;
            let mut misplaced = Vec::new();
            let mut index = 0usize;
            let decoded = media::decode_video(&path, |picture| {
                let i = index;
                index += 1;
                let view = picture.view();
                let region = video_code::locate_region(&view, StreamKind::Screen);
                let expected = region.map(|region| {
                    let (rw, rh) = (region.x1 - region.x0, region.y1 - region.y0);
                    (
                        region.x0 + (src_w / 2.0 - cx0) / cw * rw,
                        region.y0 + (src_h / 2.0 - cy0) / ch * rh,
                        side / ch * rh,
                    )
                });
                // The code is off the screen region's centre, so it is read
                // where the crop puts it.
                let screen = match expected {
                    Some((x, y, s)) => {
                        video_code::read_code_near(&view, StreamKind::Screen, x, y, s)
                    }
                    None => video_code::Readout::Absent,
                };
                frames.push(common::OutputFrame {
                    pts_secs: picture.pts_secs,
                    readout: video_code::FrameReadout {
                        screen,
                        camera: video_code::read_stream(&view, StreamKind::Camera),
                    },
                    hash: 0,
                    size: (view.width(), view.height()),
                    camera_region: None,
                    screen_colour: None,
                });
                if i % common::LAYOUT_SAMPLE_EVERY != 0 {
                    return;
                }
                let (Some(region), Some((expect_cx, expect_cy, expect_side))) = (region, expected)
                else {
                    misplaced.push(format!("frame {i}: no screen region"));
                    return;
                };
                let rh = region.y1 - region.y0;
                let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for y in (region.y0.ceil() as usize)..(region.y1 as usize).min(view.height()) {
                    for x in (region.x0.ceil() as usize)..(region.x1 as usize).min(view.width()) {
                        let (cb, cr) = view.chroma(x, y);
                        if cb.hypot(cr) < 16.0 {
                            x0 = x0.min(x as f64);
                            y0 = y0.min(y as f64);
                            x1 = x1.max(x as f64 + 1.0);
                            y1 = y1.max(y as f64 + 1.0);
                        }
                    }
                }
                let tolerance = 0.03 * rh;
                let (cx, cy, s) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, y1 - y0);
                if x1 < x0
                    || (cx - expect_cx).abs() > tolerance
                    || (cy - expect_cy).abs() > tolerance
                    || (s - expect_side).abs() > tolerance
                {
                    misplaced.push(format!(
                        "frame {i}: code square centre ({cx:.1}, {cy:.1}) side {s:.1}, crop puts it at ({expect_cx:.1}, {expect_cy:.1}) side {expect_side:.1}"
                    ));
                }
            });
            if let Err(e) = decoded {
                case.problem("error", format!("decode: {e:?}"));
            }
            common::check_sequence(&mut case, &model, &frames, 30, true);
            if !misplaced.is_empty() {
                case.problem(
                    "layout",
                    format!(
                        "cropped screen misplaced in {} sampled frames: {}",
                        misplaced.len(),
                        misplaced[..misplaced.len().min(3)].join("; ")
                    ),
                );
            }
        }
    }
    common::finish(case);
}

/// Even padding: the exported screen sits inside the same margin on every
/// side, a fraction of the screen's shorter side, in auto aspect and inside
/// a fixed 16:9 frame (where the shorter canvas side sets the margin).
#[test]
fn even_padding() {
    use cap_project::{AspectRatio, PaddingMode};
    use cap_rendering::{ProjectUniforms, RenderOptions};
    use cap_verify::{
        media,
        video_code::{self, PixelSource},
    };
    let spec = catalog::basic(report::tier());
    let id = case_id(
        &spec.name,
        "even-padding",
        Format::Mp4,
        30,
        Decoder::Default,
    );
    if !report::selected(&id) {
        return;
    }
    let project = common::project(&spec);
    let mut case = Case::new(&id);
    let dir = common::scratch_dir(&id);
    for (name, aspect) in [("auto", None), ("wide", Some(AspectRatio::Wide))] {
        let mut config = project.config();
        config.camera.hide = true;
        let fixed_aspect = aspect.is_some();
        config.aspect_ratio = aspect;
        config.background.padding = 10.0;
        config.background.padding_mode = PaddingMode::Even;
        let options = RenderOptions {
            camera_size: None,
            screen_size: XY::new(catalog::SCREEN_W, catalog::SCREEN_H),
            preserve_screen_alpha: false,
        };
        let resolution = XY::new(RES.0, RES.1);
        let expected_size = ProjectUniforms::get_output_size(&options, &config, resolution);
        let expected = ProjectUniforms::display_offset(&options, &config, resolution).coord;
        let run = ExportRun {
            custom_bpp: None,
            fps: 30,
            resolution: RES,
            format: Format::Mp4,
            decoder: Decoder::Default,
        };
        let out = dir.path().join(format!("{name}.mp4"));
        let path = match common::runtime().block_on(common::export(&project, config, &run, &out)) {
            Ok(path) => path,
            Err(e) => {
                case.problem("error", format!("{name}: export failed: {e}"));
                continue;
            }
        };
        let mut wrong = Vec::new();
        let mut sampled = 0usize;
        let mut index = 0usize;
        let decoded = media::decode_video(&path, |picture| {
            let i = index;
            index += 1;
            if i % common::LAYOUT_SAMPLE_EVERY != 0 {
                return;
            }
            sampled += 1;
            let view = picture.view();
            let size = (view.width() as u32, view.height() as u32);
            if size != expected_size {
                wrong.push(format!(
                    "frame {i}: {size:?}, layout says {expected_size:?}"
                ));
                return;
            }
            let Some(region) = video_code::locate_region(&view, video_code::StreamKind::Screen)
            else {
                wrong.push(format!("frame {i}: no screen region"));
                return;
            };
            let margins = [
                region.x0,
                region.y0,
                f64::from(size.0) - region.x1,
                f64::from(size.1) - region.y1,
            ];
            let shorter = margins[1].min(margins[3]);
            let uneven = if !fixed_aspect {
                // Same margin on every side, give or take the output's
                // even-dimension rounding.
                margins.iter().any(|m| (m - shorter).abs() > 3.0)
            } else {
                // The frame's height binds: equal top and bottom, the rest
                // centred across.
                (margins[1] - margins[3]).abs() > 2.0 || (margins[0] - margins[2]).abs() > 2.0
            };
            let misplaced =
                (margins[0] - expected.x).abs() > 2.0 || (margins[1] - expected.y).abs() > 2.0;
            if uneven || misplaced {
                wrong.push(format!(
                    "frame {i}: margins l/t/r/b {:.1}/{:.1}/{:.1}/{:.1}, layout puts the screen at ({:.1}, {:.1})",
                    margins[0], margins[1], margins[2], margins[3], expected.x, expected.y
                ));
            }
        });
        if let Err(e) = decoded {
            case.problem("error", format!("{name}: decode: {e:?}"));
        }
        if sampled == 0 {
            case.problem("layout", format!("{name}: no frames sampled"));
        } else if wrong.is_empty() {
            case.note(format!(
                "{name}: {sampled} frames, {}x{} with the screen at ({:.1}, {:.1})",
                expected_size.0, expected_size.1, expected.x, expected.y
            ));
        } else {
            case.problem(
                "layout",
                format!(
                    "{name}: {} of {sampled} sampled frames: {}",
                    wrong.len(),
                    wrong[..wrong.len().min(3)].join("; ")
                ),
            );
        }
    }
    common::finish(case);
}

/// Audio of a Studio project recorded through the real recording pipeline:
/// every marker the synthetic mic and loopback system audio emitted (at a
/// known time on the same clock as the screen frames) must be heard once in
/// the export, in sync with the screen frame emitted at the same time. This
/// checks the recording pipeline's audio timestamps (anchoring, gap filling,
/// start times in recording-meta) end to end; the audio oracle's own fixtures
/// are written with exact timing and never pass through the recorder.
#[test]
fn recorded_studio_audio() {
    use cap_verify::{
        audio_code::{self, AudioSource, MARKER_SECS},
        media,
        video_code::StreamKind,
    };
    let spec = catalog::recorded_studio(report::tier());
    let id = case_id(
        &format!("rec-{}", spec.name),
        "full-audio",
        Format::Mp4,
        30,
        Decoder::Default,
    );
    if !report::selected(&id) {
        return;
    }
    let project = common::recorded(&spec);
    let mut case = Case::new(&id);
    let dir = common::scratch_dir(&id);
    let run = ExportRun {
        custom_bpp: None,
        fps: 30,
        resolution: RES,
        format: Format::Mp4,
        decoder: Decoder::Default,
    };
    let out = dir.path().join("a.mp4");
    match common::runtime().block_on(common::export(&project, project.config(), &run, &out)) {
        Err(e) => case.problem("error", format!("export failed: {e}")),
        Ok(path) => {
            let frames = common::read_output(&path, None);
            match media::decode_audio(&path, Some(48_000)) {
                Err(e) => case.problem("error", format!("decode audio: {e:?}")),
                Ok(decoded) => {
                    let mut mono = decoded.mono();
                    let lead = (decoded.start_secs * 48_000.0).round() as i64;
                    if lead > 0 {
                        let mut padded = vec![0.0; lead as usize];
                        padded.extend_from_slice(&mono);
                        mono = padded;
                    } else if lead < 0 {
                        mono.drain(..(-lead as usize).min(mono.len()));
                    }
                    let frame = 1.0 / 30.0;
                    let mut missing = Vec::new();
                    let mut doubled = Vec::new();
                    let mut off = Vec::new();
                    let mut checked = 0;
                    for (source, emitted_from) in [
                        (
                            AudioSource::Mic,
                            spec.segments
                                .iter()
                                .map(|s| s.mic_delay)
                                .collect::<Vec<_>>(),
                        ),
                        (
                            AudioSource::System,
                            spec.segments
                                .iter()
                                .map(|s| s.system_audio.then_some(0.0))
                                .collect(),
                        ),
                    ] {
                        let heard = audio_code::locate_markers(&mono, 48_000, source);
                        if std::env::var_os("CAP_VERIFY_DUMP_AUDIO").is_some() {
                            for h in &heard {
                                eprintln!(
                                    "  heard {}: {:?} at {:.4}s gain {:.3}",
                                    source.name(),
                                    h.index,
                                    h.time_secs,
                                    h.gain
                                );
                            }
                            let file = project.path.join("content/segments/segment-0").join(
                                if source == AudioSource::Mic {
                                    "audio-input.ogg"
                                } else {
                                    "system_audio.ogg"
                                },
                            );
                            if let Ok(src) = media::decode_audio(&file, Some(48_000)) {
                                for h in audio_code::locate_markers(&src.mono(), 48_000, source) {
                                    eprintln!(
                                        "  file {}: {:?} at {:.4}s (+{:.4}) gain {:.3}",
                                        source.name(),
                                        h.index,
                                        h.time_secs,
                                        src.start_secs,
                                        h.gain
                                    );
                                }
                            }
                        }
                        for (clip, segment) in spec.segments.iter().enumerate() {
                            let Some(from) = emitted_from[clip] else {
                                continue;
                            };
                            let schedule = audio_code::standard_schedule(
                                source,
                                0.1,
                                segment.duration - 0.1,
                                0.5,
                            );
                            for placement in schedule {
                                let t = placement.time_secs;
                                if t < from || t + MARKER_SECS > segment.duration - 0.05 {
                                    continue;
                                }
                                let slot = (t * 30.0).floor() as u32;
                                let Some(shown) = frames.iter().position(|f| {
                                    f.readout.get(StreamKind::Screen).marker().is_some_and(|m| {
                                        usize::from(m.segment) == clip && m.index == slot
                                    })
                                }) else {
                                    continue;
                                };
                                let shown_at = shown as f64 * frame;
                                let hits: Vec<_> = heard
                                    .iter()
                                    .filter(|h| {
                                        h.index == Some(placement.index)
                                            && (h.time_secs - shown_at).abs() < 1.0
                                    })
                                    .collect();
                                let what = format!(
                                    "{} #{} (clip {clip}, {t:.3} s)",
                                    source.name(),
                                    placement.index
                                );
                                match hits.as_slice() {
                                    [] => missing.push(what),
                                    [h] => {
                                        checked += 1;
                                        let av = h.time_secs - shown_at;
                                        if av.abs() > frame + 0.005 {
                                            off.push(format!("{what} {:+.1} ms", av * 1000.0));
                                        }
                                    }
                                    _ => doubled.push(what),
                                }
                            }
                        }
                    }
                    if !missing.is_empty() || !doubled.is_empty() {
                        case.problem(
                            "audio",
                            format!(
                                "recorded markers: {} missing (first {:?}), {} heard twice (first {:?})",
                                missing.len(),
                                missing.first(),
                                doubled.len(),
                                doubled.first()
                            ),
                        );
                    }
                    if !off.is_empty() {
                        case.problem(
                            "sync",
                            format!(
                                "{} of {checked} recorded markers out of sync with the screen frame emitted with them (limit one frame + 5 ms): {}",
                                off.len(),
                                off[..off.len().min(3)].join("; ")
                            ),
                        );
                    } else {
                        case.note(format!("{checked} recorded markers in sync"));
                    }
                }
            }
        }
    }
    common::finish(case);
}

/// Epoch-anchored audio (the product's loopback system audio): the track's
/// time 0 is the pipeline epoch, so silence must stand in for the time
/// between the epoch and the first captured frame, or every sample plays
/// early by that much. A head under the recorder's 70 ms gap threshold is
/// covered only by that head silence; a longer one is also caught by gap
/// filling. Recorded fresh every run (no fixture cache).
#[test]
fn recorded_epoch_audio_head() {
    use cap_verify::media;
    const TOLERANCE_SECS: f64 = 0.005;
    let rt = common::runtime();
    let mut failures = Vec::new();
    for head in [0.04, 0.3] {
        let id = format!("export/recorded-epoch-audio/head-{:.0}ms", head * 1000.0);
        if !report::selected(&id) {
            continue;
        }
        let mut case = Case::new(&id);
        let dir = common::scratch_dir(&id);
        match rt.block_on(cap_verify::pipeline::record_epoch_audio(
            dir.path(),
            head,
            0.6,
        )) {
            Err(e) => case.problem("error", format!("record: {e}")),
            Ok((path, track_start)) => match media::decode_audio(&path, Some(48_000)) {
                Err(e) => case.problem("error", format!("decode: {e:?}")),
                Ok(decoded) => {
                    let mono = decoded.mono();
                    match mono.iter().position(|v| v.abs() > 0.05) {
                        None => case.problem("audio-missing", "the recorded tone is silent"),
                        Some(index) => {
                            let heard = track_start + decoded.start_secs + index as f64 / 48_000.0;
                            let error = heard - head;
                            if error.abs() > TOLERANCE_SECS {
                                case.problem(
                                    "sync",
                                    format!(
                                        "audio captured {:.1} ms after the epoch is heard at {:.1} ms on the track ({:+.1} ms; track start {:.1} ms, file start {:.1} ms)",
                                        head * 1000.0,
                                        heard * 1000.0,
                                        error * 1000.0,
                                        track_start * 1000.0,
                                        decoded.start_secs * 1000.0
                                    ),
                                );
                            }
                            case.note(format!(
                                "tone heard at {:.2} ms (captured at {:.1} ms)",
                                heard * 1000.0,
                                head * 1000.0
                            ));
                        }
                    }
                }
            },
        }
        if let Err(message) = report::settle(case) {
            failures.push(message);
        }
    }
    common::assert_passed(failures);
}

fn camera_blur_and_captions(config: &mut ProjectConfiguration) {
    config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Light;
    let segments: Vec<cap_project::CaptionTrackSegment> = (0..12)
        .map(|i| {
            serde_json::from_value(serde_json::json!({
                "id": format!("caption-{i}"),
                "start": f64::from(i) * 0.6,
                "end": f64::from(i) * 0.6 + 0.5,
                "text": format!("Caption number {i} on the timeline"),
            }))
            .unwrap()
        })
        .collect();
    config.captions = Some(cap_project::CaptionsData {
        segments: segments
            .iter()
            .map(|segment| cap_project::CaptionSegment {
                id: segment.id.clone(),
                start: segment.start as f32,
                end: segment.end as f32,
                text: segment.text.clone(),
                words: Vec::new(),
                recording_clip: None,
            })
            .collect(),
        settings: cap_project::CaptionSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    });
    config
        .timeline
        .as_mut()
        .expect("verification projects have a timeline")
        .caption_segments = segments;
}

/// Every export with camera background blur starts a segmentation session.
/// Where ONNX Runtime has no DirectML, the second one in a process used to end
/// it (a null call inside ort's DirectML registration), so a second export, or
/// an export after the editor preview, crashed on Windows.
#[test]
fn camera_blur_exports_twice_in_one_process() {
    if !report::selected("export/multi-segment/camera-blur-twice") {
        return;
    }
    let project = common::project(&catalog::multi_segment(report::tier()));
    let mut config = project.config();
    camera_blur_and_captions(&mut config);
    let rt = common::runtime();
    let dir = common::scratch_dir("export/multi-segment/camera-blur-twice");
    for attempt in 0..2 {
        let run = ExportRun {
            custom_bpp: None,
            fps: 30,
            resolution: (1920, 1080),
            format: Format::Mp4,
            decoder: Decoder::Default,
        };
        let path = dir.path().join(format!("attempt-{attempt}.mp4"));
        let output = rt
            .block_on(common::export(&project, config.clone(), &run, &path))
            .unwrap_or_else(|error| panic!("export {attempt} failed: {error}"));
        let frames = common::read_output(&output, None);
        assert!(
            frames.len() > 30,
            "export {attempt} wrote {} frames",
            frames.len()
        );
    }
}
