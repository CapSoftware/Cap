use std::{collections::BTreeMap, path::Path, sync::OnceLock, time::Instant};

use serde::Serialize;
use serde_json::Value;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, System};

use crate::{
    crash_capture::UncleanEnd,
    permissions,
    store::{self, GeneralSettings, SettingsEnum as _},
};

const MAX_RECENT_OPERATIONS: usize = 12;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub sampled_at: String,
    pub app_version: &'static str,
    pub source_revision: Option<&'static str>,
    pub source_dirty: Option<bool>,
    pub debug_build: bool,
    pub os: String,
    pub kernel_version: Option<String>,
    pub arch: &'static str,
    pub cpu_brand: String,
    pub logical_cores: usize,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<u64>,
    pub total_memory_bytes: Option<u64>,
    pub available_memory_bytes: Option<u64>,
    pub free_disk_bytes: Option<u64>,
    pub total_disk_bytes: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub max_fps: u32,
    pub settings: Settings,
    pub permissions: Option<Permissions>,
    pub screen_capture_supported: Option<bool>,
    pub previous_unclean_exit: Option<bool>,
    pub previous_session: Option<PreviousSession>,
    pub recent_errors: Option<usize>,
    pub recent_health_events: Option<usize>,
    pub recent_operations: Vec<Operation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier_failure: Option<Operation>,
    pub dropped_updates: u64,
    pub omitted_records: u64,
    pub logger_dropped_messages: Option<u64>,
    pub journal_write_failures: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub studio_quality: &'static str,
    pub custom_recordings_folder: bool,
    pub instant_max_resolution: u32,
    pub max_fps_match_display: bool,
    pub studio_video_bitrate_mbps: Option<u32>,
    pub custom_cursor_capture: bool,
    pub crash_recovery_recording: bool,
    pub out_of_process_muxer: bool,
    pub native_camera_preview: bool,
    pub editor_preview_quality: &'static str,
    pub editor_preview_speed: f64,
    pub update_channel: &'static str,
}

impl From<&GeneralSettings> for Settings {
    fn from(settings: &GeneralSettings) -> Self {
        Self {
            studio_quality: settings.studio_recording_quality.as_json(),
            custom_recordings_folder: settings
                .recordings_path
                .as_deref()
                .is_some_and(|path| Path::new(path).is_absolute()),
            instant_max_resolution: settings.instant_mode_max_resolution,
            max_fps_match_display: settings.max_fps_match_display,
            studio_video_bitrate_mbps: settings.studio_video_bitrate_mbps,
            custom_cursor_capture: settings.custom_cursor_capture,
            crash_recovery_recording: settings.crash_recovery_recording,
            out_of_process_muxer: settings.out_of_process_muxer,
            native_camera_preview: settings.enable_native_camera_preview,
            editor_preview_quality: settings.editor_preview_quality.as_json(),
            editor_preview_speed: settings.editor_preview_speed.as_f64(),
            update_channel: settings.update_channel.as_json(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub screen_recording_granted: bool,
    pub accessibility_granted: bool,
    pub microphone: &'static str,
    pub camera: &'static str,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousSession {
    pub native_crash: bool,
    pub blur_active: bool,
    pub hardware_encoder_active: bool,
}

static PREVIOUS_SESSION: OnceLock<Option<PreviousSession>> = OnceLock::new();

pub fn remember_previous_session(previous: Option<&UncleanEnd>) {
    let _ = PREVIOUS_SESSION.set(previous.map(|end| PreviousSession {
        native_crash: end.native_crash.is_some(),
        blur_active: end.blur_active,
        hardware_encoder_active: !end.hardware_encoders.is_empty(),
    }));
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub operation: String,
    pub stage: String,
    pub outcome: String,
    pub started_at_unix_ms: Option<u64>,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    pub metrics: BTreeMap<String, Value>,
}

impl Operation {
    fn read(record: &Value) -> Option<Self> {
        let mut operation = Self {
            operation: label(&record["operation"])?,
            stage: label(&record["stage"])?,
            outcome: label(&record["outcome"])?,
            started_at_unix_ms: record["startedAtUnixMs"].as_u64(),
            elapsed_ms: record["elapsedMs"].as_u64()?,
            ..Self::default()
        };
        if operation.outcome == "in_progress"
            && let Some(start) = operation.started_at_unix_ms
        {
            let now = chrono::Utc::now().timestamp_millis() as u64;
            operation.elapsed_ms = operation.elapsed_ms.max(now.saturating_sub(start));
        }
        for field in record["fields"].as_array()?.iter().filter(|f| !f.is_null()) {
            let Some(name) = field["name"].as_str() else {
                continue;
            };
            let value = &field["value"];
            match name {
                "event" => operation.event = label(value),
                "output_health"
                    if matches!(
                        value.as_str(),
                        Some("healthy" | "repaired" | "degraded" | "damaged")
                    ) =>
                {
                    operation.metrics.insert(name.to_string(), value.clone());
                }
                _ if is_metric(name) && (value.is_u64() || value.is_boolean()) => {
                    operation.metrics.insert(name.to_string(), value.clone());
                }
                _ => {}
            }
        }
        Some(operation)
    }
}

fn label(value: &Value) -> Option<String> {
    let name = value.as_str()?;
    (!name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
    .then(|| name.to_string())
}

fn is_metric(name: &str) -> bool {
    matches!(
        name,
        "requested_fps"
            | "requested_width"
            | "requested_height"
            | "source_width"
            | "source_height"
            | "source_segments"
            | "segments"
            | "clips"
            | "start_frame"
            | "captions"
            | "music"
            | "streaming_audio"
            | "system_audio"
            | "microphone"
            | "camera"
            | "fragmented"
            | "out_of_process_muxer"
            | "custom_cursor"
            | "microphone_sample_rate"
            | "microphone_channels"
            | "microphone_wireless"
            | "camera_width"
            | "camera_height"
            | "camera_fps_numerator"
            | "camera_fps_denominator"
            | "audio_decode_wait_ms"
            | "warmup_ms"
            | "audio_output_init_ms"
            | "clock_start_ms"
            | "audio_output_started"
            | "frames_skipped"
            | "drop_rate_basis_points"
            | "gap_ms"
            | "waited_ms"
            | "bytes_remaining"
            | "attempt"
            | "starvation_ms"
            | "occurrences_in_process"
    )
}

impl Snapshot {
    fn read_operations(&mut self, history: &Value) {
        self.dropped_updates = history["droppedUpdates"].as_u64().unwrap_or_default();
        self.omitted_records = history["omittedRecords"].as_u64().unwrap_or_default();
        self.logger_dropped_messages = history["loggerDroppedMessages"].as_u64();
        self.journal_write_failures = history["journalWriteFailures"].as_u64().unwrap_or_default();
        if history["status"] != "available" {
            return;
        }
        let Some(records) = history["records"].as_array() else {
            return;
        };
        self.recent_errors = Some(
            records
                .iter()
                .filter(|r| r["outcome"] == "returned_error")
                .count(),
        );
        self.recent_health_events = Some(
            records
                .iter()
                .filter(|r| r["operation"] == "process_health")
                .count(),
        );
        let mut newest_first = records.iter().rev();
        self.recent_operations = newest_first
            .by_ref()
            .filter_map(Operation::read)
            .take(MAX_RECENT_OPERATIONS)
            .collect();
        self.earlier_failure = newest_first
            .filter(|record| record["outcome"] == "returned_error")
            .find_map(Operation::read);
    }
}

pub struct Sampler {
    system: System,
    os: String,
    kernel_version: Option<String>,
    permissions: Option<Permissions>,
    previous_cpu: Option<(Instant, u64)>,
}

impl Sampler {
    pub fn new() -> Self {
        let mut system = System::new();
        system.refresh_cpu_list(CpuRefreshKind::nothing());
        Self {
            system,
            os: System::long_os_version().unwrap_or_else(|| std::env::consts::OS.to_string()),
            kernel_version: System::kernel_version(),
            permissions: permissions::check_raw_preflight().map(|raw| Permissions {
                screen_recording_granted: raw.screen_granted,
                accessibility_granted: raw.accessibility_granted,
                microphone: super::permission_status_str(raw.microphone.status()),
                camera: super::permission_status_str(raw.camera.status()),
            }),
            previous_cpu: None,
        }
    }

    pub fn sample(&mut self, settings: &GeneralSettings) -> Snapshot {
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let process = process_reading(&mut self.system).unwrap_or_default();
        let cpus = self.system.cpus();
        let current = process.cpu_ms.map(|ms| (Instant::now(), ms));
        let cpu_percent = current.zip(self.previous_cpu).and_then(|(now, last)| {
            cpu_share(
                now.1.checked_sub(last.1)?,
                now.0.saturating_duration_since(last.0),
                cpus.len(),
            )
        });
        self.previous_cpu = current;
        let total = self.system.total_memory();
        let mut snapshot = Snapshot {
            sampled_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            app_version: env!("CARGO_PKG_VERSION"),
            source_revision: option_env!("CAP_BUILD_REVISION").filter(|revision| {
                (7..=64).contains(&revision.len())
                    && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
            }),
            source_dirty: option_env!("CAP_BUILD_DIRTY").and_then(|value| value.parse().ok()),
            debug_build: cfg!(debug_assertions),
            os: self.os.clone(),
            kernel_version: self.kernel_version.clone(),
            arch: std::env::consts::ARCH,
            cpu_brand: cpus
                .first()
                .map(|cpu| cpu.brand().trim().to_string())
                .unwrap_or_default(),
            logical_cores: cpus.len(),
            cpu_percent,
            memory_bytes: process.memory_bytes.filter(|bytes| *bytes > 0),
            total_memory_bytes: (total > 0).then_some(total),
            available_memory_bytes: (total > 0).then(|| self.system.available_memory()),
            uptime_secs: process.uptime_secs,
            max_fps: settings.max_fps,
            settings: Settings::from(settings),
            permissions: self.permissions,
            screen_capture_supported: cfg!(any(target_os = "macos", target_os = "windows"))
                .then_some(true),
            previous_unclean_exit: PREVIOUS_SESSION.get().map(Option::is_some),
            previous_session: PREVIOUS_SESSION.get().copied().flatten(),
            ..Snapshot::default()
        };
        if let Ok(history) = serde_json::to_value(cap_utils::operation_diagnostics::snapshot()) {
            snapshot.read_operations(&history);
        }
        snapshot
    }
}

#[derive(Default)]
struct ProcessReading {
    cpu_ms: Option<u64>,
    memory_bytes: Option<u64>,
    uptime_secs: Option<u64>,
}

#[cfg(not(target_os = "linux"))]
fn process_reading(system: &mut System) -> Option<ProcessReading> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};

    let pid = Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cpu()
            .with_memory(),
    );
    let process = system.process(pid)?;
    Some(ProcessReading {
        cpu_ms: Some(process.accumulated_cpu_time()),
        memory_bytes: Some(process.memory()),
        uptime_secs: Some(process.run_time()),
    })
}

#[cfg(target_os = "linux")]
fn process_reading(_: &mut System) -> Option<ProcessReading> {
    // Even a single-PID refresh in sysinfo 0.35 raises the process-wide soft
    // RLIMIT_NOFILE to the hard limit and walks all of /proc.
    let stat = std::fs::read("/proc/self/stat").ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok();
    let ticks_per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok();
    let page_bytes = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok();
    linux_process_reading(&stat, uptime.as_deref(), ticks_per_second, page_bytes)
}

#[cfg(any(target_os = "linux", test))]
fn linux_process_reading(
    stat: &[u8],
    uptime: Option<&str>,
    ticks_per_second: Option<u64>,
    page_bytes: Option<u64>,
) -> Option<ProcessReading> {
    let end = stat.iter().rposition(|&byte| byte == b')')?;
    let fields = std::str::from_utf8(&stat[end + 1..])
        .ok()?
        .split_ascii_whitespace();
    let field = |index: usize| fields.clone().nth(index - 3)?.parse::<u64>().ok();
    let millis = |ticks: u64| ticks.checked_mul(1000)?.checked_div(ticks_per_second?);
    let cpu_ms = field(14).and_then(|user| millis(user.checked_add(field(15)?)?));
    let memory_bytes = field(24).and_then(|pages| pages.checked_mul(page_bytes?));
    let uptime_secs = uptime.and_then(|text| {
        let seconds = text.split_ascii_whitespace().next()?.parse().ok()?;
        let boot_elapsed = std::time::Duration::try_from_secs_f64(seconds).ok()?;
        let start = std::time::Duration::from_millis(millis(field(22)?)?);
        Some(boot_elapsed.checked_sub(start)?.as_secs())
    });
    Some(ProcessReading {
        cpu_ms,
        memory_bytes,
        uptime_secs,
    })
}

fn cpu_share(cpu_ms: u64, elapsed: std::time::Duration, logical_cores: usize) -> Option<f64> {
    if elapsed.is_zero() || logical_cores == 0 {
        return None;
    }
    let percent = cpu_ms as f64 / (elapsed.as_secs_f64() * 10.0 * logical_cores as f64);
    Some((percent.clamp(0.0, 100.0) * 100.0).round() / 100.0)
}

pub fn recording_volume(settings: &GeneralSettings) -> Option<(u64, u64)> {
    let override_dir = std::env::var("CAP_GPUI_RECORDINGS_DIR").ok();
    recording_volume_for(
        override_dir.as_deref(),
        settings.recordings_path.as_deref().map(Path::new),
        &store::app_data_dir(),
    )
}

fn recording_volume_for(
    override_dir: Option<&str>,
    saved: Option<&Path>,
    app_data: &Path,
) -> Option<(u64, u64)> {
    if let Some(dir) = override_dir.filter(|dir| !dir.trim().is_empty()) {
        return disk_space(Path::new(dir));
    }
    saved
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .and_then(disk_space)
        .or_else(|| disk_space(&app_data.join("recordings")))
        .or_else(|| disk_space(app_data))
}

#[cfg(unix)]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    fn block_bytes(blocks: impl Into<u64>, size: impl Into<u64>) -> u64 {
        blocks.into().saturating_mul(size.into())
    }

    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    let size = if stat.f_frsize == 0 {
        stat.f_bsize
    } else {
        stat.f_frsize
    };
    Some((
        block_bytes(stat.f_bavail, size),
        block_bytes(stat.f_blocks, size),
    ))
}

#[cfg(any(windows, test))]
fn windows_disk_path(units: impl Iterator<Item = u16>) -> Option<Vec<u16>> {
    let mut wide: Vec<_> = units.collect();
    if wide.contains(&0) {
        return None;
    }
    let last = wide.last_mut()?;
    let separator = u16::from(b'\\');
    if *last == u16::from(b'/') {
        *last = separator;
    } else if *last != separator {
        wide.push(separator);
    }
    wide.push(0);
    Some(wide)
}

#[cfg(windows)]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide = windows_disk_path(path.as_os_str().encode_wide())?;
    let (mut free, mut total) = (0, 0);
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    (ok != 0).then_some((free, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    const PROC_STAT: &[u8] =
        b"42 (Cap ) (\xff) R 1 2 3 4 5 6 7 8 9 10 250 125 0 0 0 0 1 0 925 17000 13 0\n";

    #[test]
    fn linux_stat_counts_only_process_ticks_and_converts_pages() {
        let process =
            linux_process_reading(PROC_STAT, Some("20.51 350.01\n"), Some(250), Some(16384))
                .unwrap();
        assert_eq!(process.cpu_ms, Some(1500));
        assert_eq!(process.memory_bytes, Some(13 * 16384));
        assert_eq!(process.uptime_secs, Some(16));
    }

    #[test]
    fn missing_linux_measurements_stay_unknown() {
        assert!(linux_process_reading(b"", None, None, None).is_none());
        let partial = linux_process_reading(PROC_STAT, None, Some(250), None).unwrap();
        assert_eq!(partial.cpu_ms, Some(1500));
        assert_eq!(partial.memory_bytes, None);
        assert_eq!(partial.uptime_secs, None);
        let invalid = linux_process_reading(PROC_STAT, Some("20.51"), Some(0), Some(4096)).unwrap();
        assert_eq!(invalid.cpu_ms, None);
        assert_eq!(invalid.memory_bytes, Some(13 * 4096));
        assert_eq!(invalid.uptime_secs, None);
        let truncated =
            linux_process_reading(b"42 (Cap) S 1 2", Some("5"), Some(100), Some(4096)).unwrap();
        assert_eq!(truncated.cpu_ms, None);
        assert_eq!(truncated.memory_bytes, None);
        assert_eq!(truncated.uptime_secs, None);
    }

    #[test]
    fn cpu_is_a_share_of_the_whole_machine() {
        assert_eq!(cpu_share(2_000, Duration::from_secs(2), 8), Some(12.5));
        assert_eq!(cpu_share(5_000, Duration::from_secs(2), 2), Some(100.0));
        assert_eq!(cpu_share(0, Duration::from_secs(2), 2), Some(0.0));
        assert_eq!(cpu_share(50, Duration::ZERO, 8), None);
        assert_eq!(cpu_share(50, Duration::from_secs(2), 0), None);
    }

    #[test]
    fn snapshot_excludes_private_settings_and_operation_data() {
        let settings = GeneralSettings {
            recordings_path: Some("/Users/Private/recordings".into()),
            server_url: "https://private.invalid/?token=Private".into(),
            default_project_name_template: Some("Private".into()),
            ..GeneralSettings::default()
        };
        let mut snapshot = Snapshot {
            settings: Settings::from(&settings),
            ..Snapshot::default()
        };
        snapshot.read_operations(&json!({
            "status": "available",
            "records": [{
                "operation": "studio_recording", "stage": "finalizing",
                "outcome": "returned_error", "elapsedMs": 502,
                "operationId": {"process": 1234}, "fields": [
                    {"name": "requested_fps", "value": 60},
                    {"name": "microphone", "value": true},
                    {"name": "resource", "value": "123Private456"},
                    {"name": "user_id", "value": 1234},
                    {"name": "event", "value": "/Users/Private"},
                    {"name": "camera", "value": "Private"},
                    null
                ]
            }, {
                "operation": "process_health", "stage": "started", "outcome": "observed",
                "elapsedMs": 0, "fields": [{"name": "event", "value": "audio_gap"}]
            }]
        }));
        assert_eq!(snapshot.recent_errors, Some(1));
        assert_eq!(snapshot.recent_health_events, Some(1));
        assert_eq!(
            snapshot.recent_operations[0].event.as_deref(),
            Some("audio_gap")
        );
        let metrics = &snapshot.recent_operations[1].metrics;
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics["requested_fps"], 60);
        assert_eq!(metrics["microphone"], true);
        let report = serde_json::to_string(&snapshot).unwrap();
        assert!(!report.contains("Private"));
        assert!(!report.contains("operationId"));
    }

    #[test]
    fn unavailable_history_is_not_a_clean_bill_of_health() {
        let mut snapshot = Snapshot::default();
        snapshot.read_operations(&json!({"status": "busy", "records": [], "droppedUpdates": 12}));
        assert_eq!(snapshot.recent_errors, None);
        assert_eq!(snapshot.recent_health_events, None);
        assert_eq!(snapshot.dropped_updates, 12);
    }

    #[test]
    fn recent_details_are_bounded_without_losing_older_error_counts() {
        let records: Vec<_> = (0..64)
            .map(|i| {
                json!({
                    "operation": "editor_playback",
                    "stage": "loop_ended",
                    "outcome": if i == 0 { "returned_error" } else { "returned_ok" },
                    "startedAtUnixMs": 1_000 + i,
                    "elapsedMs": i,
                    "fields": []
                })
            })
            .collect();
        let mut snapshot = Snapshot::default();
        snapshot.read_operations(&json!({"status": "available", "records": records}));
        assert_eq!(snapshot.recent_errors, Some(1));
        assert_eq!(snapshot.recent_operations.len(), MAX_RECENT_OPERATIONS);
        assert_eq!(snapshot.recent_operations[0].elapsed_ms, 63);
        assert_eq!(
            snapshot.recent_operations[0].started_at_unix_ms,
            Some(1_063)
        );
        assert_eq!(
            snapshot.earlier_failure.unwrap().started_at_unix_ms,
            Some(1_000)
        );
    }

    #[test]
    fn disk_probe_does_not_create_a_missing_recordings_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (free, total) = disk_space(dir.path()).unwrap();
        assert!(total > 0 && free <= total);
        let missing = dir.path().join("recordings");
        assert_eq!(disk_space(&missing), None);
        assert!(!missing.exists());
    }

    #[test]
    fn unavailable_saved_drive_uses_app_storage_without_creating_folders() {
        let profile = tempfile::tempdir().unwrap();
        let app_data = profile.path();
        let custom = app_data.join("disconnected").join("clips");
        let default = app_data.join("recordings");
        let (_, total) = disk_space(app_data).unwrap();
        let (available, capacity) = recording_volume_for(None, Some(&custom), app_data).unwrap();
        assert_eq!(capacity, total);
        assert!(available <= capacity);
        assert!(!custom.parent().unwrap().exists());
        assert!(!default.exists());

        std::fs::create_dir(&default).unwrap();
        assert!(recording_volume_for(Some(" "), Some(&custom), app_data).is_some());
        assert!(!custom.exists());
    }

    #[test]
    fn explicit_recording_override_never_falls_back_to_the_user_library() {
        let profile = tempfile::tempdir().unwrap();
        let missing = profile.path().join("missing");
        let existing = profile.path();
        assert!(recording_volume_for(None, Some(existing), &missing).is_some());
        assert_eq!(
            recording_volume_for(Some(missing.to_str().unwrap()), Some(existing), existing),
            None
        );
        assert!(!missing.exists());
    }

    #[test]
    fn windows_disk_paths_have_a_trailing_backslash_and_one_terminator() {
        for (input, expected) in [
            (r"\\server\share", r"\\server\share\"),
            (r"\\server\share\", r"\\server\share\"),
            (r"\\?\UNC\server\share\录像", r"\\?\UNC\server\share\录像\"),
            (r"C:\", r"C:\"),
            (r"C:\Cap/recordings/", r"C:\Cap/recordings\"),
        ] {
            assert_eq!(
                windows_disk_path(input.encode_utf16()).unwrap(),
                expected.encode_utf16().chain([0]).collect::<Vec<_>>()
            );
        }
        assert!(windows_disk_path("".encode_utf16()).is_none());
        assert!(windows_disk_path("C:\\Cap\0other".encode_utf16()).is_none());
    }
}
